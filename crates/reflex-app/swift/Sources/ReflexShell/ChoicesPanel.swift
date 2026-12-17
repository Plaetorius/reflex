// The engine's numbered question ("Which one? 1. Archive (Inbox) or 2.
// Archive (Drafts)?") as rows to click, just above the request pill. The
// question itself stays the pill's line, as any `ask` does; the rows only
// add a way to answer. A click sends the row's number as a typed line, the
// same answer as typing "2" or saying "the second one". The parsing and
// when the rows go are AskChoices and ChoicePrompt (ReflexShellCore).
//
// The panel never takes focus or activates Reflex: the app in front stays
// in front. Each row takes the first click.

import AppKit
import ReflexShellCore

/// Never key, never main.
private final class ChoicesNSPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// One clickable row: its number in a small capsule, the choice's words.
final class ChoiceRowView: NSView {
    var onClick: () -> Void = {}
    private let number = NSTextField(labelWithString: "")
    private let label = NSTextField(labelWithString: "")
    private var hovering = false { didSet { needsDisplay = true } }

    static let height: CGFloat = 30

    init(index: Int, text: String) {
        super.init(frame: NSRect(x: 0, y: 0, width: 300, height: ChoiceRowView.height))
        number.stringValue = "\(index + 1)"
        number.font = .monospacedDigitSystemFont(ofSize: 11, weight: .bold)
        number.textColor = .white
        number.alignment = .center
        label.stringValue = text
        label.font = .systemFont(ofSize: 13)
        label.lineBreakMode = .byTruncatingTail
        addSubview(number)
        addSubview(label)
        setAccessibilityRole(.button)
        setAccessibilityLabel("\(index + 1). \(text)")
        toolTip = "Choose \(index + 1)"
    }

    required init?(coder: NSCoder) { nil }

    override func layout() {
        super.layout()
        number.frame = NSRect(x: 10, y: (bounds.height - 16) / 2 - 1, width: 20, height: 16)
        label.frame = NSRect(x: 38, y: (bounds.height - 18) / 2, width: bounds.width - 46, height: 18)
    }

    override func draw(_ dirtyRect: NSRect) {
        if hovering {
            NSColor.labelColor.withAlphaComponent(0.08).setFill()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 2, dy: 1), xRadius: 8, yRadius: 8).fill()
        }
        let badge = NSRect(x: 10, y: (bounds.height - 20) / 2, width: 20, height: 20)
        YarnTint.fill.setFill()
        NSBezierPath(ovalIn: badge).fill()
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { onClick() }
    override func accessibilityPerformPress() -> Bool { onClick(); return true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                                       owner: self, userInfo: nil))
    }
    override func mouseEntered(with event: NSEvent) { hovering = true }
    override func mouseExited(with event: NSEvent) { hovering = false }
}

final class ChoicesPanel {
    private let panel: ChoicesNSPanel
    /// A row was clicked: its index from 0.
    var onChoose: (Int) -> Void = { _ in }

    init() {
        panel = ChoicesNSPanel(contentRect: NSRect(x: 0, y: 0, width: 320, height: 100),
                               styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        panel.isFloatingPanel = true
        panel.level = .floating
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
    }

    /// The card with its rows, for the panel and for renders.
    static func card(_ c: AskChoices, width: CGFloat = 320, choose: @escaping (Int) -> Void) -> NSView {
        let pad: CGFloat = 6
        let h = CGFloat(c.options.count) * ChoiceRowView.height + 2 * pad
        let fx = NSVisualEffectView(frame: NSRect(x: 0, y: 0, width: width, height: h))
        fx.material = .popover
        fx.blendingMode = .behindWindow
        fx.state = .active
        fx.wantsLayer = true
        fx.layer?.cornerRadius = 12
        fx.layer?.masksToBounds = true
        for (i, o) in c.options.enumerated() {
            let row = ChoiceRowView(index: i, text: o)
            row.frame = NSRect(x: pad, y: h - pad - CGFloat(i + 1) * ChoiceRowView.height,
                               width: width - 2 * pad, height: ChoiceRowView.height)
            row.onClick = { choose(i) }
            fx.addSubview(row)
        }
        return fx
    }

    /// Shows the rows above `pill` (screen space), or at the bottom of the
    /// main display when the pill is not shown.
    func show(_ c: AskChoices, above pill: CGRect?) {
        let width = max(min(pill?.width ?? 320, 420), 260)
        let view = ChoicesPanel.card(c, width: width) { [weak self] i in self?.onChoose(i) }
        let size = view.frame.size
        var origin: CGPoint
        if let pill {
            origin = CGPoint(x: pill.minX, y: pill.maxY + 8)
        } else {
            let v = NSScreen.screens.first?.visibleFrame ?? .zero
            origin = CGPoint(x: v.midX - size.width / 2, y: v.minY + 90)
        }
        // Kept on the pill's display.
        if let s = NSScreen.screens.first(where: { $0.frame.contains(origin) }) ?? NSScreen.screens.first {
            let v = s.visibleFrame
            // No room above the pill (it sits at the top): below it.
            if let pill, origin.y + size.height > v.maxY - 4 { origin.y = pill.minY - 8 - size.height }
            origin.x = min(max(origin.x, v.minX + 4), v.maxX - size.width - 4)
            origin.y = min(max(origin.y, v.minY + 4), v.maxY - size.height - 4)
        }
        panel.contentView = view
        panel.setFrame(NSRect(origin: origin, size: size), display: true)
        panel.orderFrontRegardless()
    }

    func hide() { panel.orderOut(nil) }
}
