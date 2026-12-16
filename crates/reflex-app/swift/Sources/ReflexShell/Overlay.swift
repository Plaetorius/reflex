// The overlay: one line, small, borderless, non-activating, click-through,
// above other windows, near the top (or bottom) centre of the main screen.
// It never takes focus.

import AppKit
import ReflexShellCore

final class Overlay {
    private let panel: NSPanel
    private let label: NSTextField
    private var generation = 0
    var atTop = true
    var linger: TimeInterval = 2.5

    init() {
        panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 420, height: 36),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: true)
        panel.isFloatingPanel = true
        panel.level = .statusBar
        panel.ignoresMouseEvents = true
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = true
        panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]

        let box = NSView()
        box.wantsLayer = true
        box.layer?.backgroundColor = NSColor(calibratedWhite: 0, alpha: 0.78).cgColor
        box.layer?.cornerRadius = 10
        label = NSTextField(labelWithString: "")
        label.textColor = .white
        label.font = .systemFont(ofSize: 15)
        label.lineBreakMode = .byTruncatingTail
        label.maximumNumberOfLines = 1
        label.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(label)
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 14),
            label.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -14),
            label.centerYAnchor.constraint(equalTo: box.centerYAnchor),
        ])
        panel.contentView = box
    }

    /// Shows one line. `fade` lets it disappear after the linger time;
    /// otherwise it stays until the next line.
    func show(_ text: String, fade: Bool) {
        show(NSAttributedString(string: text, attributes: [.foregroundColor: NSColor.white]), hideAfter: fade ? linger : nil)
    }

    /// Shows one line from RequestDisplay: hides after `line.hideAfter`
    /// (nil: stays, only while a request is busy). `attributed` overrides
    /// the look (a corrected transcript).
    func show(_ line: DisplayLine, attributed: NSAttributedString? = nil) {
        let colour: NSColor = line.style == .subtle ? NSColor.white.withAlphaComponent(0.7) : .white
        if attributed == nil, line.style == .listening {
            // The microphone is open: a red dot before the words.
            let t = NSMutableAttributedString(string: "● ", attributes: [.foregroundColor: NSColor.systemRed])
            t.append(NSAttributedString(string: line.text, attributes: [.foregroundColor: colour]))
            return show(t, hideAfter: line.hideAfter)
        }
        show(attributed ?? NSAttributedString(string: line.text, attributes: [.foregroundColor: colour]),
             hideAfter: line.hideAfter)
    }

    /// Shows a corrected transcript: corrected words underlined and
    /// tinted, so they can be told apart from what was heard as said.
    func showCorrected(_ parts: [(text: String, corrected: Bool)]) {
        show(Overlay.corrected(parts, base: .white, mark: .systemYellow), hideAfter: nil)
    }

    /// A corrected transcript as one attributed line: corrected words
    /// underlined in `mark`. Also used by the request pill.
    static func corrected(_ parts: [(text: String, corrected: Bool)], base: NSColor, mark: NSColor) -> NSAttributedString {
        let line = NSMutableAttributedString()
        for p in parts {
            var attrs: [NSAttributedString.Key: Any] = [.foregroundColor: base]
            if p.corrected {
                attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
                attrs[.foregroundColor] = mark
            }
            line.append(NSAttributedString(string: p.text, attributes: attrs))
        }
        return line
    }

    private func show(_ text: NSAttributedString, hideAfter: Double?) {
        generation += 1
        let mine = generation
        label.attributedStringValue = text
        let width = min(max(label.intrinsicContentSize.width + 28, 160), 720)
        if let screen = NSScreen.main {
            let f = screen.visibleFrame
            let y = atTop ? f.maxY - 36 - 8 : f.minY + 48
            panel.setFrame(NSRect(x: f.midX - width / 2, y: y, width: width, height: 36), display: true)
        }
        panel.alphaValue = 1
        panel.orderFrontRegardless()
        guard let wait = hideAfter else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + wait) { [weak self] in
            guard let self, self.generation == mine else { return }
            NSAnimationContext.runAnimationGroup({ ctx in
                ctx.duration = 0.4
                self.panel.animator().alphaValue = 0
            }, completionHandler: { [weak self] in
                guard let self, self.generation == mine else { return }
                self.panel.orderOut(nil)
            })
        }
    }

    func hide() {
        generation += 1
        panel.orderOut(nil)
    }
}
