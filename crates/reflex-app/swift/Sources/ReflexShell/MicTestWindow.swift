// Test microphone…: runs the bundled speech helper's self-test
// (`reflex-voice-coreml --self-test --seconds 3`) and shows what it prints
// in a small text window. It records from the microphone only because the
// user chose the menu item; nothing is written to disk by the shell, and
// the output stays in this window.

import AppKit

final class MicTestWindow: NSObject, NSWindowDelegate {
    private var window: NSWindow?
    private let text = NSTextView()
    private var process: Process?
    private var output = Data()

    /// The helper next to the shell's executable in Reflex.app.
    static var helperURL: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/reflex-voice-coreml")
    }

    func run() {
        show()
        if let p = process, p.isRunning { return }
        let helper = MicTestWindow.helperURL
        guard FileManager.default.isExecutableFile(atPath: helper.path) else {
            set("The speech helper is not in this build (Contents/MacOS/reflex-voice-coreml). "
                + "Build Reflex.app with the speech helper to test the microphone.")
            return
        }
        set("Recording 3 s from the microphone… speak now.\n\n")
        output = Data()
        let p = Process()
        p.executableURL = helper
        p.arguments = ["--self-test", "--seconds", "3"]
        let pipe = Pipe()
        p.standardOutput = pipe
        p.standardError = pipe
        pipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let d = h.availableData
            guard !d.isEmpty else { return }
            DispatchQueue.main.async { self?.append(d) }
        }
        p.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                pipe.fileHandleForReading.readabilityHandler = nil
                let rest = pipe.fileHandleForReading.readDataToEndOfFile()
                self?.append(rest)
                self?.appendLine("\n[exit \(proc.terminationStatus)]")
                self?.process = nil
            }
        }
        do {
            try p.run()
            process = p
            // A hung helper is stopped; the test takes 3 s.
            DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak p] in
                if let p, p.isRunning { p.terminate() }
            }
        } catch {
            set("Could not start the speech helper: \(error.localizedDescription)")
        }
    }

    private func show() {
        if window == nil {
            let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 480, height: 260),
                             styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: true)
            w.title = "Reflex: test microphone"
            w.isReleasedWhenClosed = false
            w.delegate = self
            let scroll = NSScrollView(frame: w.contentLayoutRect)
            scroll.autoresizingMask = [.width, .height]
            scroll.hasVerticalScroller = true
            text.frame = scroll.bounds
            text.autoresizingMask = [.width]
            text.isEditable = false
            text.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
            text.textContainerInset = NSSize(width: 8, height: 8)
            scroll.documentView = text
            w.contentView = scroll
            w.center()
            window = w
        }
        NSApp.activate()
        window?.makeKeyAndOrderFront(nil)
    }

    private func set(_ s: String) { text.string = s }

    private func append(_ d: Data) {
        guard !d.isEmpty else { return }
        appendLine(String(decoding: d, as: UTF8.self))
    }

    private func appendLine(_ s: String) {
        text.textStorage?.append(NSAttributedString(string: s, attributes: [
            .font: NSFont.monospacedSystemFont(ofSize: 11, weight: .regular), .foregroundColor: NSColor.textColor]))
        text.scrollToEndOfDocument(nil)
    }

    func windowWillClose(_ notification: Notification) {
        if let p = process, p.isRunning { p.terminate() }
    }
}
