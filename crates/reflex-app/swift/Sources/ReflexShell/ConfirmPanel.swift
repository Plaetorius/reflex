// The confirm prompt: the engine's plain sentence, the gate's reasons, a
// countdown, Confirm and Cancel.
//
// Keyboard: Return confirms, Esc cancels. The panel is non-activating: it
// becomes the key window so it gets those keys, but Reflex never becomes
// the active app, so the app the action is aimed at stays frontmost and
// gets its key window back when the panel closes. Nothing needs restoring.
//
// Safety: only an explicit Confirm sends yes. The countdown running out,
// Esc, closing the panel and a quit are all a no (the engine also treats
// silence as a no and closes the prompt itself). Keys and clicks in the
// first half second are ignored, so a Return typed into another app just as
// the prompt appears cannot confirm it.

import AppKit

final class ConfirmPanel: NSObject, NSWindowDelegate {
    private let panel: NSPanel
    private let sentence = NSTextField(wrappingLabelWithString: "")
    private let reasons = NSTextField(wrappingLabelWithString: "")
    private let countdown = NSTextField(labelWithString: "")
    private var id: UInt64?
    private var deadline = Date()
    private var shownAt = Date()
    private var timer: Timer?
    /// Called once per prompt with the user's explicit answer.
    var onAnswer: (UInt64, Bool) -> Void = { _, _ in }

    static let guardTime: TimeInterval = 0.5

    override init() {
        panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 440, height: 170),
            styleMask: [.titled, .nonactivatingPanel, .utilityWindow],
            backing: .buffered, defer: true)
        super.init()
        panel.title = "Reflex: confirm"
        panel.isFloatingPanel = true
        panel.level = .modalPanel
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.delegate = self

        sentence.font = .systemFont(ofSize: 14, weight: .semibold)
        sentence.preferredMaxLayoutWidth = 400
        reasons.font = .systemFont(ofSize: 12)
        reasons.textColor = .secondaryLabelColor
        reasons.preferredMaxLayoutWidth = 400
        countdown.font = .monospacedDigitSystemFont(ofSize: 12, weight: .regular)
        countdown.textColor = .secondaryLabelColor

        let cancel = NSButton(title: "Cancel", target: self, action: #selector(cancelPressed))
        cancel.keyEquivalent = "\u{1b}"
        let confirm = NSButton(title: "Confirm", target: self, action: #selector(confirmPressed))
        confirm.keyEquivalent = "\r"
        let buttons = NSStackView(views: [countdown, NSView(), cancel, confirm])
        buttons.orientation = .horizontal
        let stack = NSStackView(views: [sentence, reasons, buttons])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.edgeInsets = NSEdgeInsets(top: 16, left: 20, bottom: 16, right: 20)
        buttons.translatesAutoresizingMaskIntoConstraints = false
        stack.addConstraint(buttons.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -40))
        panel.contentView = stack
    }

    var isShown: Bool { id != nil }

    func show(id: UInt64, description: String, reasons why: [String], countdownMs: UInt64) {
        self.id = id
        sentence.stringValue = description
        reasons.stringValue = why.isEmpty ? "" : "Asks because: " + why.joined(separator: ", ")
        shownAt = Date()
        deadline = shownAt.addingTimeInterval(Double(countdownMs) / 1000)
        tick()
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in self?.tick() }
        panel.center()
        // Key, so Return and Esc reach it; never activates Reflex.
        panel.makeKeyAndOrderFront(nil)
    }

    /// Closes the prompt without answering (the engine closed it).
    func close(id: UInt64) {
        if self.id == id { dismiss() }
    }

    func dismiss() {
        id = nil
        timer?.invalidate()
        timer = nil
        panel.orderOut(nil)
    }

    private func tick() {
        let left = deadline.timeIntervalSinceNow
        if left <= 0 {
            // Time is up: a no. The engine treats the silence as a no and
            // closes the prompt on its side; nothing is sent.
            dismiss()
            return
        }
        countdown.stringValue = "Cancels in \(Int(left.rounded(.up))) s"
    }

    private func answer(_ yes: Bool) {
        guard let id else { return }
        if yes && Date().timeIntervalSince(shownAt) < ConfirmPanel.guardTime { return }
        onAnswer(id, yes)
        dismiss()
    }

    @objc private func confirmPressed() { answer(true) }
    @objc private func cancelPressed() { answer(false) }

    func windowWillClose(_ notification: Notification) { answer(false) }
}
