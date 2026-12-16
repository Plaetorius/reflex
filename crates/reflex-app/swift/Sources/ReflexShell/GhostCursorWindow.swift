// Reflex's own cursor: a glowing pointer on a small transparent window
// that lets every click through, is on every Space and never takes focus.
// On a `pointer` message it glides (ease-out, a slight arc) from where it
// is, or from the real pointer, to the element the engine acts on, pulses
// there, shows a short label, and fades out a moment later.
//
// It is the visible trace of what the engine does through accessibility:
// it never moves the real pointer and never posts an event. Paths, timing
// and the coordinate conversion are in ReflexShellCore (GhostCursor).

import AppKit
import ReflexProtocol
import ReflexShellCore

/// Never key, never main: it only draws.
private final class GhostPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// The drawn cursor, its pulse ring and its label. Drawn in draw(_:), so it
/// renders offscreen too.
final class GhostCursorView: NSView {
    /// Where the tip is in this view.
    static let tip = CGPoint(x: 30, y: 56)
    static let size = CGSize(width: 260, height: 86)

    var action: PointerAction = .click { didSet { needsDisplay = true } }
    var label: String? { didSet { needsDisplay = true } }
    /// The press pulse: ring scale and alpha, and the cursor's squeeze.
    var ring: CGFloat = 0 { didSet { needsDisplay = true } }
    var ringAlpha: CGFloat = 0 { didSet { needsDisplay = true } }
    var squeeze: CGFloat = 1 { didSet { needsDisplay = true } }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    private static let top = NSColor(calibratedRed: 0.55, green: 0.45, blue: 1.0, alpha: 1)
    private static let bottom = NSColor(calibratedRed: 0.32, green: 0.22, blue: 0.86, alpha: 1)

    override func draw(_ dirtyRect: NSRect) {
        let tip = GhostCursorView.tip
        // The pulse ring round the tip.
        if ringAlpha > 0.01 {
            let r = 9 * ring
            let ringPath = NSBezierPath(ovalIn: NSRect(x: tip.x - r, y: tip.y - r, width: 2 * r, height: 2 * r))
            ringPath.lineWidth = 2
            GhostCursorView.top.withAlphaComponent(ringAlpha).setStroke()
            ringPath.stroke()
            GhostCursorView.top.withAlphaComponent(ringAlpha * 0.18).setFill()
            ringPath.fill()
        }

        // The arrow, tip at the origin, pointing up-left; squeezed toward
        // the tip on a press.
        let s = 1.4 * squeeze
        let pts: [CGPoint] = [(0, 0), (0, -17.5), (4.4, -13.6), (7.4, -20.2), (10.2, -19.0), (7.3, -12.6), (12.6, -12.6)]
            .map { CGPoint(x: tip.x + $0.0 * s, y: tip.y + $0.1 * s) }
        let arrow = NSBezierPath()
        arrow.move(to: pts[0])
        for p in pts.dropFirst() { arrow.line(to: p) }
        arrow.close()
        arrow.lineJoinStyle = .round

        NSGraphicsContext.saveGraphicsState()
        let glow = NSShadow()
        glow.shadowColor = GhostCursorView.top.withAlphaComponent(0.85)
        glow.shadowBlurRadius = 9
        glow.shadowOffset = .zero
        glow.set()
        GhostCursorView.bottom.setFill()
        arrow.fill()
        NSGraphicsContext.restoreGraphicsState()
        NSGradient(starting: GhostCursorView.top, ending: GhostCursorView.bottom)?.draw(in: arrow, angle: -90)
        arrow.lineWidth = 1.6
        NSColor.white.setStroke()
        arrow.stroke()

        // The label, a small dark capsule below and right of the arrow.
        guard let label, !label.isEmpty else { return }
        let text = NSAttributedString(string: label, attributes: [
            .font: NSFont.systemFont(ofSize: 11, weight: .semibold),
            .foregroundColor: NSColor.white,
        ])
        let ts = text.size()
        let box = NSRect(x: tip.x + 20, y: tip.y - 28 - 20, width: min(ts.width + 18, bounds.width - tip.x - 18), height: 20)
        let capsule = NSBezierPath(roundedRect: box, xRadius: 10, yRadius: 10)
        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.3)
        shadow.shadowBlurRadius = 6
        shadow.shadowOffset = NSSize(width: 0, height: -1)
        shadow.set()
        NSGradient(starting: GhostCursorView.top, ending: GhostCursorView.bottom)?.draw(in: capsule, angle: -90)
        NSGraphicsContext.restoreGraphicsState()
        NSColor.white.withAlphaComponent(0.35).setStroke()
        capsule.lineWidth = 0.75
        capsule.stroke()
        NSGraphicsContext.saveGraphicsState()
        capsule.addClip()
        text.draw(at: NSPoint(x: box.minX + 9, y: box.midY - ts.height / 2))
        NSGraphicsContext.restoreGraphicsState()
    }
}

final class GhostCursorWindow {
    private let panel: GhostPanel
    private let view = GhostCursorView(frame: NSRect(origin: .zero, size: GhostCursorView.size))
    private var timer: Timer?
    private var position: CGPoint?
    private var glide: GhostCursor.Glide?
    private var glideStart: Double = 0
    private var shownAt: Double = 0
    private var arrivedAt: Double?
    private var hidingAt: Double?
    private var reduced = false

    init() {
        panel = GhostPanel(contentRect: NSRect(origin: .zero, size: GhostCursorView.size),
                           styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        panel.isFloatingPanel = true
        // Above menus too: the engine may act in the menu bar.
        panel.level = NSWindow.Level(rawValue: NSWindow.Level.popUpMenu.rawValue + 1)
        panel.ignoresMouseEvents = true
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = true
        panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
        panel.contentView = view
    }

    private var now: Double { CACurrentMediaTime() }

    /// Glides to the engine's target (from where it is, or from the real
    /// pointer when it was not shown), then pulses and lingers.
    func point(at target: PointerTarget, reduced: Bool) {
        let screens = NSScreen.screens
        guard let main = screens.first else { return }
        self.reduced = reduced
        let to = GhostCursor.tip(of: target, mainHeight: main.frame.height, screens: screens.map(\.frame))
        let t = now
        let visible = panel.isVisible && hidingAt == nil && position != nil
        let from = visible ? position! : (reduced ? to : NSEvent.mouseLocation)
        if !visible { shownAt = t }
        hidingAt = nil
        glide = GhostCursor.Glide(from: from, to: to, reduced: reduced)
        glideStart = t
        arrivedAt = nil
        view.action = target.action
        view.label = GhostCursor.label(target)
        view.ring = 0
        view.ringAlpha = 0
        view.squeeze = 1
        move(to: from)
        if !panel.isVisible {
            panel.alphaValue = 0
            panel.orderFrontRegardless()
        }
        tick()
        startTimer()
    }

    /// Fades out now.
    func hide() {
        guard panel.isVisible, hidingAt == nil else { return }
        hidingAt = now
        startTimer()
    }

    private func startTimer() {
        guard timer == nil else { return }
        timer = Timer.scheduledTimer(withTimeInterval: 1.0 / 120, repeats: true) { [weak self] _ in self?.tick() }
    }

    private func stop() {
        timer?.invalidate()
        timer = nil
        panel.orderOut(nil)
        position = nil
        glide = nil
        arrivedAt = nil
        hidingAt = nil
    }

    private func tick() {
        let t = now
        if let hidingAt {
            let a = 1 - (t - hidingAt) / GhostCursor.fadeOut
            if a <= 0 { return stop() }
            panel.alphaValue = min(panel.alphaValue, CGFloat(a))
            return
        }
        if let g = glide {
            let e = t - glideStart
            move(to: g.position(at: e))
            if g.done(at: e) {
                glide = nil
                arrivedAt = t
            }
        }
        if let arrived = arrivedAt {
            let since = t - arrived
            if let p = GhostCursor.pulse(at: since, reduced: reduced) {
                view.ring = p.ring
                view.ringAlpha = p.alpha
                view.squeeze = p.squeeze
            } else if view.ringAlpha != 0 || view.squeeze != 1 {
                view.ringAlpha = 0
                view.squeeze = 1
            }
            if GhostCursor.gone(sinceArrived: since) { return stop() }
        }
        panel.alphaValue = GhostCursor.alpha(sinceShown: t - shownAt, sinceArrived: arrivedAt.map { t - $0 })
    }

    /// Puts the window so the drawn tip is at `p` (AppKit global space).
    private func move(to p: CGPoint) {
        position = p
        let tip = GhostCursorView.tip
        panel.setFrameOrigin(NSPoint(x: (p.x - tip.x).rounded(), y: (p.y - tip.y).rounded()))
    }
}
