// "Type a request": one text field in a non-activating panel, so the app in
// front stays in front and a request acts on it. The text goes to the
// engine and nowhere else; the field is cleared when the panel closes.

import AppKit

final class TypePanel: NSObject, NSWindowDelegate, NSTextFieldDelegate {
    private let panel: NSPanel
    private let field = NSTextField(string: "")
    var onSubmit: (String) -> Void = { _ in }

    override init() {
        panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 460, height: 56),
            styleMask: [.titled, .closable, .nonactivatingPanel, .utilityWindow],
            backing: .buffered, defer: true)
        super.init()
        panel.title = "Reflex: type a request (Return runs it, Esc closes)"
        panel.isFloatingPanel = true
        panel.level = .floating
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.delegate = self
        field.placeholderString = "open notes"
        field.font = .systemFont(ofSize: 15)
        field.target = self
        field.action = #selector(submit)
        field.delegate = self
        field.frame = NSRect(x: 12, y: 14, width: 436, height: 26)
        field.autoresizingMask = [.width]
        panel.contentView?.addSubview(field)
    }

    /// Shows the panel, optionally with text to edit (the last transcript).
    func show(prefill: String = "", title: String = "Reflex: type a request (Return runs it, Esc closes)") {
        panel.title = title
        field.stringValue = prefill
        panel.center()
        panel.makeKeyAndOrderFront(nil)
        panel.makeFirstResponder(field)
    }

    @objc private func submit() {
        let text = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        close()
        if !text.isEmpty { onSubmit(text) }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool {
        if sel == #selector(NSResponder.cancelOperation(_:)) {
            close()
            return true
        }
        return false
    }

    private func close() {
        field.stringValue = ""
        panel.orderOut(nil)
    }

    func windowWillClose(_ notification: Notification) { field.stringValue = "" }
}
