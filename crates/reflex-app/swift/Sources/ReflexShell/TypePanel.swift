// The command field: the main input surface. The global shortcut (default
// Option+Space) or the menu brings it up near the top of the active screen
// with the field focused.
//
// It is a non-activating panel that can become key: it takes the typing,
// but Reflex never becomes the active app, so the app that was in front
// stays in front and is the target of the request. Return submits and
// closes, Esc closes, the shortcut again closes, Up and Down recall recent
// lines (kept in memory only by CommandFieldModel; nothing typed is written
// anywhere).
//
// What to do is CommandFieldModel's answer; this class performs the effects
// in the order given. On submit that order is: close, resign key, send. The
// send is refused if the panel is somehow still visible or key, so input the
// engine delivers can never land in this field.
//
// If the engine is not running, the panel says so and offers Restart; it
// sends nothing and never acts on its own.

import AppKit
import ReflexProtocol
import ReflexShellCore

/// Borderless panels cannot become key by default; this one must, to take
/// typing. It never becomes main and never activates Reflex.
final class CommandPanelWindow: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

final class TypePanel: NSObject, NSWindowDelegate, NSTextFieldDelegate {
    private let panel: CommandPanelWindow
    private let field = NSTextField(string: "")
    private let hint = NSTextField(labelWithString: "")
    private let downLabel = NSTextField(labelWithString: "The engine is not running. Nothing is sent.")
    private let restartButton = NSButton(title: "Restart engine", target: nil, action: nil)
    private let downRow: NSStackView
    private(set) var model = CommandFieldModel()

    /// Delivers a submitted line to the engine. Called only after the panel
    /// is closed and no longer key.
    var send: (ShellMessage) -> Void = { _ in }
    /// The user pressed Restart engine.
    var onRestart: () -> Void = {}
    /// The shortcut as shown in the hint ("⌥Space").
    var shortcut = HotKeySpec.default.display { didSet { refreshHint() } }

    static let width: CGFloat = 600

    override init() {
        panel = CommandPanelWindow(
            contentRect: NSRect(x: 0, y: 0, width: TypePanel.width, height: 80),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: true)
        downRow = NSStackView(views: [downLabel, NSView(), restartButton])
        super.init()
        panel.isFloatingPanel = true
        panel.level = .floating
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = false
        panel.isMovableByWindowBackground = false
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        panel.delegate = self

        field.placeholderString = "open notes"
        field.font = .systemFont(ofSize: 22)
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.delegate = self

        hint.font = .systemFont(ofSize: 11)
        hint.textColor = .secondaryLabelColor
        downLabel.font = .systemFont(ofSize: 12, weight: .medium)
        downLabel.textColor = .systemRed
        restartButton.target = self
        restartButton.action = #selector(restartPressed)
        restartButton.controlSize = .small
        downRow.orientation = .horizontal
        downRow.isHidden = true

        let stack = NSStackView(views: [field, downRow, hint])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 6
        stack.edgeInsets = NSEdgeInsets(top: 14, left: 18, bottom: 10, right: 18)
        stack.translatesAutoresizingMaskIntoConstraints = false
        for v in [field, downRow, hint] {
            v.translatesAutoresizingMaskIntoConstraints = false
            stack.addConstraint(v.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -36))
        }

        let background = NSVisualEffectView()
        background.material = .popover
        background.blendingMode = .behindWindow
        background.state = .active
        background.wantsLayer = true
        background.layer?.cornerRadius = 12
        background.layer?.masksToBounds = true
        background.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: background.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: background.trailingAnchor),
            stack.topAnchor.constraint(equalTo: background.topAnchor),
            stack.bottomAnchor.constraint(equalTo: background.bottomAnchor),
        ])
        panel.contentView = background
        refreshHint()
    }

    // MARK: Inputs

    /// The global shortcut.
    func toggle() { apply(model.toggle()) }

    /// The menu item, or Edit last transcript (with the transcript).
    func show(prefill: String = "", purpose: CommandPurpose = .request) {
        apply(model.open(prefill: prefill, purpose: purpose))
    }

    /// The engine said hello (true) or exited (false).
    func setEngineUp(_ up: Bool) { apply(model.engine(up: up)) }

    /// Read back by the self-check; nothing else depends on these.
    var isVisible: Bool { panel.isVisible }
    var isKey: Bool { panel.isKeyWindow }
    var fieldHasFocus: Bool {
        guard let editor = panel.firstResponder as? NSTextView else { return false }
        return editor.delegate as? NSTextField === field
    }
    var fieldText: String { field.stringValue }
    var engineDownShown: Bool { !downRow.isHidden }
    var frame: NSRect { panel.frame }

    /// The self-check types without a keyboard; the user never reaches this.
    func setTextForSelfCheck(_ text: String) { field.stringValue = text }
    func submitForSelfCheck() { apply(model.submit(field.stringValue)) }
    func upForSelfCheck() { apply(model.up(current: field.stringValue)) }

    @objc private func restartPressed() { onRestart() }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool {
        switch sel {
        case #selector(NSResponder.insertNewline(_:)):
            apply(model.submit(field.stringValue))
        case #selector(NSResponder.cancelOperation(_:)):
            apply(model.dismiss())
        case #selector(NSResponder.moveUp(_:)):
            apply(model.up(current: field.stringValue))
        case #selector(NSResponder.moveDown(_:)):
            apply(model.down(current: field.stringValue))
        default:
            return false
        }
        return true
    }

    /// A click in another app takes key status away: close, send nothing.
    func windowDidResignKey(_ notification: Notification) {
        if model.isOpen { apply(model.dismiss()) }
    }

    // MARK: Effects

    private func apply(_ effects: [CommandEffect]) {
        for effect in effects {
            switch effect {
            case .open(let prefill, let purpose):
                field.placeholderString = purpose == .request ? "open notes" : "what you meant"
                refreshHint(purpose)
                field.stringValue = prefill
                layout()
                // Key, so the field gets the typing; Reflex is not activated.
                panel.makeKeyAndOrderFront(nil)
                panel.makeFirstResponder(field)
                field.currentEditor()?.selectedRange = NSRange(location: (prefill as NSString).length, length: 0)
            case .setText(let text):
                field.stringValue = text
                field.currentEditor()?.selectedRange = NSRange(location: (text as NSString).length, length: 0)
            case .showEngineDown:
                downRow.isHidden = false
                layout()
            case .hideEngineDown:
                downRow.isHidden = true
                layout()
            case .close:
                // End editing first so no field editor is left to take keys,
                // then clear the text and order the panel out.
                panel.makeFirstResponder(nil)
                field.stringValue = ""
                downRow.isHidden = true
                panel.orderOut(nil)
            case .resignKey:
                // orderOut already resigns key; this makes it explicit and
                // certain before anything is sent.
                if panel.isKeyWindow { panel.resignKey() }
            case .send(let message):
                guard !panel.isVisible, !panel.isKeyWindow else {
                    // Cannot happen after close and resignKey; if it ever
                    // does, sending nothing is the safe side.
                    NSSound.beep()
                    continue
                }
                send(message)
            }
        }
    }

    private func refreshHint(_ purpose: CommandPurpose? = nil) {
        let p = purpose ?? model.purpose
        let what = p == .request ? "Return runs it" : "Correct what you said; Return runs it"
        hint.stringValue = "\(what) · Esc closes · ↑↓ recent · \(shortcut) shows or hides"
    }

    /// Sizes the panel to its content and centres it near the top of the
    /// active screen (the one with the key window, else the pointer's).
    private func layout() {
        let height: CGFloat = downRow.isHidden ? 84 : 116
        let mouse = NSEvent.mouseLocation
        let screen = NSScreen.main
            ?? NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) })
            ?? NSScreen.screens.first
        guard let visible = screen?.visibleFrame else { return }
        let r = commandPanelFrame(visible: visible, size: CGSize(width: TypePanel.width, height: height))
        panel.setFrame(r, display: panel.isVisible)
    }
}
