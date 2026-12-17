// Shapes over the screen (`shape`, `shape_move`, `shape_clear`): boxes,
// loops of yarn, arrows and labels, several at once, each with an optional
// number badge (numbered steps across elements). The yarn look is the one
// of "draw around" and the show-me steps (YarnInk): coral with a white
// edge and a soft shadow. Nothing is ever drawn in the menu-bar strip: a
// shape there is dropped (ShapeGeometry.place), and the windows stop below
// it.
//
// One transparent window per display that has shapes, which lets every
// click through, never takes focus and is on every Space. The only thing
// that takes a click is the small X (CloseButtonPanel): while the pointer
// is over a held drawing (a shape, or the loop of "draw around") the X
// shows near it; clicking it clears every drawing and tells the engine
// (`drawings_closed`). The pointer is read by polling its location while a
// drawing is held: no event tap, no monitor, nothing read from other apps.
// Placement, holds and hover are in ReflexShellCore (ShapeBoard,
// ShapeGeometry, CloseHover, ShapeTiming).

import AppKit
import ReflexProtocol
import ReflexShellCore

/// The yarn look shared by the overlays: a coral stroke on a white edge, the
/// coral number badge and the dark label capsule.
enum YarnInk {
    static let edge = NSColor(calibratedWhite: 1, alpha: 0.95)
    static let labelFont = NSFont.systemFont(ofSize: 11, weight: .semibold)
    static let badgeFont = NSFont.monospacedDigitSystemFont(ofSize: 10.5, weight: .bold)

    /// Strokes `path` as yarn: the white edge, then the coral line.
    static func stroke(_ path: CGPath, in ctx: CGContext, width: CGFloat = 2.4, alpha: CGFloat = 1) {
        ctx.saveGState()
        ctx.setLineCap(.round)
        ctx.setLineJoin(.round)
        ctx.addPath(path)
        ctx.setLineWidth(width + 2.6)
        ctx.setStrokeColor(edge.cgColor)
        ctx.strokePath()
        ctx.addPath(path)
        ctx.setLineWidth(width)
        ctx.setStrokeColor(YarnTint.fill.withAlphaComponent(alpha).cgColor)
        ctx.strokePath()
        ctx.restoreGState()
    }

    /// The ring round an element: a faint wash inside, yarn round it.
    static func ring(_ frame: CGRect, in ctx: CGContext) {
        let r = frame.insetBy(dx: -ShapeGeometry.ringOutset, dy: -ShapeGeometry.ringOutset)
        let corner = min(8, r.height / 2, r.width / 2)
        let p = CGPath(roundedRect: r, cornerWidth: max(corner, 0), cornerHeight: max(corner, 0), transform: nil)
        ctx.addPath(p)
        ctx.setFillColor(YarnTint.fill.withAlphaComponent(0.10).cgColor)
        ctx.fillPath()
        stroke(p, in: ctx, width: 2.2)
    }

    /// An arrow drawn this far (0…1): the line and, at its tip, the head.
    static func arrow(_ a: StepArrow, progress: CGFloat, in ctx: CGContext) {
        guard progress > 0 else { return }
        let tip = a.tip(at: progress)
        let (w1, w2) = a.wings(at: tip)
        let path = CGMutablePath()
        path.move(to: a.start)
        path.addLine(to: tip)
        path.move(to: w1)
        path.addLine(to: tip)
        path.addLine(to: w2)
        stroke(path, in: ctx)
    }

    /// The coral badge ("2/3", "1") in `box`.
    static func badge(_ text: String, in box: CGRect) {
        let t = NSAttributedString(string: text, attributes: [.font: badgeFont, .foregroundColor: NSColor.white])
        let capsule = NSBezierPath(roundedRect: box, xRadius: box.height / 2, yRadius: box.height / 2)
        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.3)
        shadow.shadowBlurRadius = 5
        shadow.shadowOffset = NSSize(width: 0, height: -1)
        shadow.set()
        YarnTint.fill.setFill()
        capsule.fill()
        NSGraphicsContext.restoreGraphicsState()
        NSColor.white.withAlphaComponent(0.9).setStroke()
        capsule.lineWidth = 1.2
        capsule.stroke()
        let s = t.size()
        t.draw(at: NSPoint(x: box.midX - s.width / 2, y: box.midY - s.height / 2))
    }

    /// The label's text and its capsule's size.
    static func labelText(_ label: String) -> (NSAttributedString, CGSize) {
        let t = NSAttributedString(string: label, attributes: [.font: labelFont, .foregroundColor: NSColor.white])
        return (t, CGSize(width: t.size().width + 18, height: 20))
    }

    /// The dark label capsule in `box`.
    static func label(_ text: NSAttributedString, in box: CGRect) {
        let capsule = NSBezierPath(roundedRect: box, xRadius: 10, yRadius: 10)
        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.3)
        shadow.shadowBlurRadius = 6
        shadow.shadowOffset = NSSize(width: 0, height: -1)
        shadow.set()
        NSColor(calibratedWhite: 0.11, alpha: 0.92).setFill()
        capsule.fill()
        NSGraphicsContext.restoreGraphicsState()
        NSColor.white.withAlphaComponent(0.28).setStroke()
        capsule.lineWidth = 0.75
        capsule.stroke()
        NSGraphicsContext.saveGraphicsState()
        capsule.addClip()
        text.draw(at: NSPoint(x: box.minX + 9, y: box.midY - text.size().height / 2))
        NSGraphicsContext.restoreGraphicsState()
    }
}

/// Never key, never main: it only draws.
private final class ShapePanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// One display's shapes, drawn in draw(_:), so it renders offscreen too.
final class ShapesView: NSView {
    /// The shapes in this view's space, with how far each is drawn in and
    /// its alpha.
    var shapes: [(shape: PlacedShape, progress: CGFloat, alpha: CGFloat)] = [] { didSet { needsDisplay = true } }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        var loopBuffer: [CGPoint] = []
        for (p, progress, alpha) in shapes where alpha > 0 {
            ctx.saveGState()
            ctx.setAlpha(alpha)
            ctx.setShadow(offset: CGSize(width: 0, height: -1), blur: 3, color: NSColor.black.withAlphaComponent(0.35).cgColor)
            ctx.beginTransparencyLayer(auxiliaryInfo: nil)
            switch p.kind {
            case .box: YarnInk.ring(p.frame, in: ctx)
            case .circle:
                let loop = YarnLoop(frame: p.frame, within: bounds,
                                    from: CGPoint(x: p.frame.minX, y: p.frame.minY))
                loop.drawn(upTo: Double(progress), into: &loopBuffer)
                if loopBuffer.count >= 2 {
                    let path = CGMutablePath()
                    path.addLines(between: loopBuffer)
                    YarnInk.stroke(path, in: ctx, width: 2.6)
                }
            case .arrow: if let a = p.arrow { YarnInk.arrow(a, progress: progress, in: ctx) }
            case .label: break
            }
            ctx.endTransparencyLayer()
            ctx.restoreGState()
            NSGraphicsContext.saveGraphicsState()
            ctx.setAlpha(alpha)
            if let label = p.label {
                let (text, size) = YarnInk.labelText(label)
                YarnInk.label(text, in: ShapeGeometry.labelRect(size: size, for: p, bounds: bounds))
            }
            if let n = p.number {
                YarnInk.badge("\(n)", in: ShapeGeometry.numberRect(for: p, bounds: bounds))
            }
            NSGraphicsContext.restoreGraphicsState()
        }
    }
}

/// The small X: the one thing over the drawings that takes a click.
final class CloseXView: NSView {
    var onClick: () -> Void = {}
    private var hovering = false

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { onClick() }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways],
                                       owner: self, userInfo: nil))
    }
    override func mouseEntered(with event: NSEvent) { hovering = true; needsDisplay = true }
    override func mouseExited(with event: NSEvent) { hovering = false; needsDisplay = true }

    override func draw(_ dirtyRect: NSRect) {
        let r = bounds.insetBy(dx: 2, dy: 2)
        let disc = NSBezierPath(ovalIn: r)
        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.35)
        shadow.shadowBlurRadius = 4
        shadow.shadowOffset = NSSize(width: 0, height: -1)
        shadow.set()
        NSColor(calibratedWhite: 0.11, alpha: hovering ? 1 : 0.88).setFill()
        disc.fill()
        NSGraphicsContext.restoreGraphicsState()
        NSColor.white.withAlphaComponent(0.85).setStroke()
        disc.lineWidth = 1
        disc.stroke()
        let k = r.width * 0.2
        let x = NSBezierPath()
        x.move(to: NSPoint(x: r.midX - k, y: r.midY - k))
        x.line(to: NSPoint(x: r.midX + k, y: r.midY + k))
        x.move(to: NSPoint(x: r.midX - k, y: r.midY + k))
        x.line(to: NSPoint(x: r.midX + k, y: r.midY - k))
        x.lineWidth = 1.8
        x.lineCapStyle = .round
        NSColor.white.setStroke()
        x.stroke()
    }
}

final class ShapesOverlay {
    private var board = ShapeBoard()
    private var panels: [ShapePanel] = []
    private var timer: Timer?
    private var holdTimer: Timer?
    private var hoverTimer: Timer?
    private var hover = CloseHover()
    private let closePanel: ShapePanel
    private let closeView = CloseXView(frame: NSRect(x: 0, y: 0, width: CloseHover.side, height: CloseHover.side))

    /// Motion reduced (read when a shape comes).
    var reduced: () -> Bool = { false }
    /// Other held drawings the X closes too (the loop of "draw around"),
    /// their extents in screen space.
    var otherDrawings: () -> [CGRect] = { [] }
    /// The X was clicked: the caller clears the other drawings and tells
    /// the engine. The shapes are already gone.
    var onClose: () -> Void = {}

    init() {
        closePanel = ShapePanel(contentRect: closeView.frame, styleMask: [.borderless, .nonactivatingPanel],
                                backing: .buffered, defer: true)
        Self.setUp(closePanel, level: 2)
        // The X takes clicks; nothing else here does.
        closePanel.ignoresMouseEvents = false
        closePanel.contentView = closeView
        closeView.onClick = { [weak self] in self?.closeClicked() }
    }

    private static func setUp(_ p: NSPanel, level: Int) {
        p.isFloatingPanel = true
        // Over the app windows and menus, as the yarn ball is.
        p.level = NSWindow.Level(rawValue: NSWindow.Level.popUpMenu.rawValue + level)
        p.ignoresMouseEvents = true
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = false
        p.hidesOnDeactivate = false
        p.becomesKeyOnlyIfNeeded = true
        p.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
    }

    private var now: Double { CACurrentMediaTime() }
    var isEmpty: Bool { board.isEmpty }

    // MARK: Messages

    func show(_ s: ScreenShape) {
        board.add(s, now: now)
        refresh()
    }

    func move(id: String, frame: CircleFrame) {
        if board.move(id: id, to: frame) { refresh() }
    }

    func clear(id: String? = nil) {
        if board.clear(id: id) { refresh() }
    }

    /// The other drawings changed (a loop came or went): the X follows.
    func drawingsChanged() { pollHover() }

    // MARK: Drawing

    private func screens() -> [(frame: CGRect, visible: CGRect)] {
        NSScreen.screens.map { ($0.frame, $0.visibleFrame) }
    }

    /// The shapes placed now (the dropped ones left out).
    private func placed() -> [(HeldShape, PlacedShape)] {
        guard let main = NSScreen.screens.first else { return [] }
        let s = screens()
        return board.shapes.compactMap { h in
            ShapeGeometry.place(h.shape, mainHeight: main.frame.height, screens: s).map { (h, $0) }
        }
    }

    private func refresh() {
        let t = now
        let reduced = reduced()
        let shapes = placed()
        var animating = false
        var used = 0
        for screen in NSScreen.screens {
            let area = ShapeGeometry.drawable(frame: screen.frame, visible: screen.visibleFrame)
            let mine = shapes.filter { area.intersects($0.1.extent) }
            guard !mine.isEmpty else { continue }
            let panel: ShapePanel
            if used < panels.count {
                panel = panels[used]
            } else {
                panel = ShapePanel(contentRect: area, styleMask: [.borderless, .nonactivatingPanel],
                                   backing: .buffered, defer: true)
                Self.setUp(panel, level: 1)
                panel.contentView = ShapesView(frame: NSRect(origin: .zero, size: area.size))
                panels.append(panel)
            }
            used += 1
            if panel.frame != area {
                panel.setFrame(area, display: false)
                panel.contentView?.frame = NSRect(origin: .zero, size: area.size)
            }
            let o = area.origin
            (panel.contentView as? ShapesView)?.shapes = mine.map { h, p in
                let since = t - h.shownAt
                if ShapeTiming.animating(p.kind, since: since, reduced: reduced) { animating = true }
                let moved = p.offsetBy(dx: -o.x, dy: -o.y)
                return (moved, ShapeTiming.progress(p.kind, since: since, reduced: reduced),
                        ShapeTiming.alpha(since: since, reduced: reduced))
            }
            if !panel.isVisible { panel.orderFrontRegardless() }
        }
        for p in panels[used...] {
            p.orderOut(nil)
            (p.contentView as? ShapesView)?.shapes = []
        }
        // Draw in while something animates; then sleep until a hold ends.
        if animating {
            if timer == nil {
                timer = Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { [weak self] _ in self?.refresh() }
            }
        } else {
            timer?.invalidate()
            timer = nil
        }
        holdTimer?.invalidate()
        holdTimer = nil
        if let d = board.nextDeadline {
            holdTimer = Timer.scheduledTimer(withTimeInterval: max(d - t, 0) + 0.02, repeats: false) { [weak self] _ in
                guard let self else { return }
                self.board.tick(now: self.now)
                self.refresh()
            }
        }
        pollHover()
    }

    // MARK: The X

    /// Every held drawing's extent and the area its X keeps inside.
    private func drawings() -> [(extent: CGRect, area: CGRect)] {
        let extents = placed().map(\.1.extent) + otherDrawings()
        return extents.compactMap { e in
            let c = CGPoint(x: e.midX, y: e.midY)
            guard let s = NSScreen.screens.first(where: { $0.frame.contains(c) }) ?? NSScreen.screens.first else {
                return nil
            }
            return (e, s.visibleFrame)
        }
    }

    /// Reads the pointer while a drawing is held (10 times a second) and
    /// shows or hides the X.
    private func pollHover() {
        let d = drawings()
        let x = hover.update(pointer: NSEvent.mouseLocation, drawings: d, now: now)
        if let x {
            closePanel.setFrame(x, display: false)
            if !closePanel.isVisible { closePanel.orderFrontRegardless() }
        } else if closePanel.isVisible {
            closePanel.orderOut(nil)
        }
        if d.isEmpty {
            hoverTimer?.invalidate()
            hoverTimer = nil
        } else if hoverTimer == nil {
            hoverTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in self?.pollHover() }
        }
    }

    private func closeClicked() {
        board.clear()
        hover.reset()
        closePanel.orderOut(nil)
        refresh()
        onClose()
        pollHover()
    }
}
