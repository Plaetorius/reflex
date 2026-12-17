// Reflex's own pointer: a small ball of yarn, the toy of the cat in the
// pill. While the pill is shown the string stays tied to the cat: the first
// `pointer` of a run rolls the ball out from under the cat to the element
// the engine acts on, the string unspooling behind it; later ones roll it
// on; there it is patted (press, click), wiggles (type) or is nudged
// (focus) and shows a short label; `pointer_hide` reels it back into the
// cat. With the pill hidden, or the target on another display than the pill
// (one window cannot span displays), it is the free ball with a short
// trailing tail that fades out where it is. With motion reduced it only
// fades in at the target, with a straight thin line to the cat (or a still
// tail), and fades out.
//
// One transparent window that lets every click through, is on every Space
// and never takes focus, sized to the run (the cat, the ball, the target
// and room for the sag and the label) on one display. It ticks only while
// something moves or settles. It is the visible trace of what the engine
// does through accessibility: it never moves the real pointer and never
// posts an event.
//
// Show-me mode (`annotate`) uses the same ball: it rolls to rest just below
// the element, draws a ring round the element's frame instead of a pat
// (nothing is pressed), shows the label and the step ("Send · 1 of 3"), and
// stays until the next element, `annotate_clear` or 20 s (ShowMe). Over
// several steps the step shows as a small coral badge ("2/3") beside the
// label, and when the next element comes while one is shown, a short arrow
// is drawn from the old element to the new one, then fades with the old
// ring (StepBadge, StepArrow). A menu command (`annotate_menu`) draws
// nothing here: it is text in the pill. The run, the paths, the strings' physics, the roll and
// the moves are in ReflexShellCore (YarnPointer, YarnLine, YarnString,
// Yarn, GhostCursor); this file draws them.
//
// "Draw around" (`circle`) uses it too: the ball rolls to the start of a
// loop round the element, goes once round it (0.8 s) leaving a loop of yarn
// behind, and rests at the loop's end with the label outside the loop. On
// `circle_clear` (or its hold, a new request, Esc) the loop fades while the
// ball goes back. With motion reduced the ball appears at the loop's end
// and the whole loop fades in. The loop's shape and timing are YarnLoop and
// YarnCircleTiming.

import AppKit
import ReflexProtocol
import ReflexShellCore

/// Never key, never main: it only draws.
private final class GhostPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// The ball's colours: one flat coral fill, darker strand lines across
/// it. Coral reads on light, dark and busy backgrounds (with its white
/// edge) and stands apart from the violet of Reflex's own UI; lavender was
/// tried and was lost on purple and dark backgrounds.
enum YarnTint {
    static let fill = NSColor(calibratedRed: 1.0, green: 0.47, blue: 0.40, alpha: 1)
    static let lines = NSColor(calibratedRed: 0.74, green: 0.24, blue: 0.22, alpha: 1)
}

/// The drawn ball, its string and its label. Drawn in draw(_:), so it
/// renders offscreen too.
final class GhostCursorView: NSView {
    /// The free ball's view for renders: its centre and size.
    static let anchor = CGPoint(x: 64, y: 64)
    static let size = CGSize(width: 300, height: 132)

    var label: String?
    /// The ball's resting centre in this view.
    var ballAt = GhostCursorView.anchor
    /// The ball's size (small as it leaves the cat).
    var ballScale: CGFloat = 1
    /// The roll, in radians.
    var angle: CGFloat = 0
    /// The ball's move on a target.
    var pose = YarnPose()
    /// The string in this view's space (two points or more; empty: none).
    /// Written in place by the window.
    var strand: [CGPoint] = []
    /// A thin straight line (reduced motion, tied to the cat).
    var thin = false
    /// Show-me: the element's frame in this view's space, ringed (nil: none).
    var ring: CGRect?
    /// The pill in this view's space: the string is drawn under it (any
    /// part over the pill is left out), never over its text.
    var occluder: CGRect?
    /// "Draw around": the loop drawn so far in this view's space (empty:
    /// none), its alpha, and its box (the label goes outside it).
    var loop: [CGPoint] = []
    var loopAlpha: CGFloat = 1
    var loopBox: CGRect?
    /// Show-me over several steps: the step badge ("2/3") beside the label
    /// (nil: none); the previous element's ring and the arrow from it to
    /// this one, how much of the arrow is drawn, and their alpha.
    var badge: String?
    var prevRing: CGRect?
    var arrow: StepArrow?
    var arrowProgress: CGFloat = 1
    var arrowAlpha: CGFloat = 0

    /// Clips the string's drawing to outside the pill.
    private func clipOutPill(_ ctx: CGContext) {
        guard let o = occluder else { return }
        let p = CGMutablePath()
        p.addRect(bounds.union(o).insetBy(dx: -2, dy: -2))
        let r = min(o.height / 2, 15)
        p.addRoundedRect(in: o, cornerWidth: r, cornerHeight: r)
        ctx.addPath(p)
        ctx.clip(using: .evenOdd)
    }

    /// The ring's shape: a little outside the element, rounded.
    private func ringPath(_ ring: CGRect? = nil) -> CGPath? {
        guard let ring = ring ?? self.ring, ring.width >= 0, ring.height >= 0 else { return nil }
        let r = ring.insetBy(dx: -4, dy: -4)
        let corner = min(8, r.height / 2, r.width / 2)
        return CGPath(roundedRect: r, cornerWidth: corner, cornerHeight: corner, transform: nil)
    }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    /// The ball's centre as drawn (the move's shift and lift).
    var centre: CGPoint { CGPoint(x: ballAt.x + pose.shift, y: ballAt.y + pose.lift) }

    private static let labelFont = NSFont.systemFont(ofSize: 11, weight: .semibold)
    private static let badgeFont = NSFont.monospacedDigitSystemFont(ofSize: 10.5, weight: .bold)

    /// The step badge's text and box (StepBadge), beside the label; nil
    /// without a badge or round a loop.
    private func badgeBox() -> (NSRect, NSAttributedString)? {
        guard let badge, !badge.isEmpty, loopBox == nil else { return nil }
        let text = NSAttributedString(string: badge, attributes: [
            .font: GhostCursorView.badgeFont, .foregroundColor: NSColor.white,
        ])
        let size = StepBadge.size(textWidth: text.size().width)
        return (StepBadge.layout(label: labelSize(), badge: size, ball: ballAt, radius: Yarn.radius * ballScale,
                                 bounds: bounds).badge, text)
    }

    private func labelText() -> NSAttributedString? {
        guard let label, !label.isEmpty else { return nil }
        return NSAttributedString(string: label, attributes: [
            .font: GhostCursorView.labelFont, .foregroundColor: NSColor.white,
        ])
    }

    private func labelSize() -> CGSize? {
        labelText().map { CGSize(width: $0.size().width + 18, height: 20) }
    }

    /// The label's capsule: beside the ball on the right, or on the left
    /// when there is no room (with the step badge after it, when shown).
    private func labelBox() -> (NSRect, NSAttributedString)? {
        guard let text = labelText() else { return nil }
        if loopBox == nil, let badge, !badge.isEmpty {
            let b = NSAttributedString(string: badge, attributes: [.font: GhostCursorView.badgeFont])
            let l = StepBadge.layout(label: labelSize(), badge: StepBadge.size(textWidth: b.size().width),
                                     ball: ballAt, radius: Yarn.radius * ballScale, bounds: bounds)
            if let r = l.label { return (r, text) }
        }
        let w = text.size().width + 18
        if let loopBox {
            let size = CGSize(width: min(w, bounds.width - 8), height: 20)
            return (YarnLoop.labelRect(size: size, ball: centre, box: loopBox, bounds: bounds, avoid: occluder), text)
        }
        let r = Yarn.radius * ballScale
        var x = ballAt.x + r + 7
        if x + w > bounds.maxX - 4 { x = max(ballAt.x - r - 7 - w, bounds.minX + 4) }
        return (NSRect(x: x, y: ballAt.y - 10, width: min(w, bounds.width - 8), height: 20), text)
    }

    /// Everything drawn, for invalidating only that.
    func drawnBounds() -> CGRect {
        let m = Yarn.radius + 8
        var r = CGRect(x: centre.x - m, y: centre.y - m, width: 2 * m, height: 2 * m)
        for p in strand { r = r.union(CGRect(x: p.x - 5, y: p.y - 6, width: 10, height: 10)) }
        if let (box, _) = labelBox() { r = r.union(box.insetBy(dx: -8, dy: -9)) }
        if let (box, _) = badgeBox() { r = r.union(box.insetBy(dx: -8, dy: -9)) }
        if let ring { r = r.union(ring.insetBy(dx: -12, dy: -12)) }
        if let prevRing { r = r.union(prevRing.insetBy(dx: -12, dy: -12)) }
        if let arrow {
            r = r.union(CGRect(x: min(arrow.start.x, arrow.end.x), y: min(arrow.start.y, arrow.end.y),
                               width: abs(arrow.end.x - arrow.start.x), height: abs(arrow.end.y - arrow.start.y))
                .insetBy(dx: -14, dy: -14))
        }
        for p in loop { r = r.union(CGRect(x: p.x - 6, y: p.y - 7, width: 12, height: 12)) }
        return r
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let r = Yarn.radius
        let c = centre

        // A soft shadow under the string and the ball, so both read on any
        // background, light or dark or busy.
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: 0, height: -1), blur: 3,
                      color: NSColor.black.withAlphaComponent(0.35).cgColor)
        ctx.beginTransparencyLayer(auxiliaryInfo: nil)

        // The string: one smooth stroke through the chain (midpoint
        // quadratics), round caps. A thin white edge round the string and
        // the ball keeps them readable on a busy background.
        let edge = NSColor(calibratedWhite: 1, alpha: 0.95).cgColor
        // Show-me's ring round the element: a faint wash inside, a coral
        // line with a white edge, so it reads on any background and the
        // element inside stays readable.
        // Show-me's previous step: its ring, fading, and the arrow from it
        // to this element, drawn in from the old one.
        if arrowAlpha > 0 {
            ctx.saveGState()
            ctx.setAlpha(arrowAlpha)
            ctx.beginTransparencyLayer(auxiliaryInfo: nil)
            if let prevRing, let p = ringPath(prevRing) {
                ctx.addPath(p)
                ctx.setLineWidth(4.6)
                ctx.setStrokeColor(edge)
                ctx.strokePath()
                ctx.addPath(p)
                ctx.setLineWidth(2.2)
                ctx.setStrokeColor(YarnTint.fill.withAlphaComponent(0.7).cgColor)
                ctx.strokePath()
            }
            if let arrow, arrowProgress > 0 {
                let tip = arrow.tip(at: arrowProgress)
                let (w1, w2) = arrow.wings(at: tip)
                let path = CGMutablePath()
                path.move(to: arrow.start)
                path.addLine(to: tip)
                path.move(to: w1)
                path.addLine(to: tip)
                path.addLine(to: w2)
                ctx.setLineCap(.round)
                ctx.setLineJoin(.round)
                ctx.addPath(path)
                ctx.setLineWidth(5)
                ctx.setStrokeColor(edge)
                ctx.strokePath()
                ctx.addPath(path)
                ctx.setLineWidth(2.4)
                ctx.setStrokeColor(YarnTint.fill.cgColor)
                ctx.strokePath()
            }
            ctx.endTransparencyLayer()
            ctx.restoreGState()
        }
        if let ringPath = ringPath() {
            ctx.addPath(ringPath)
            ctx.setFillColor(YarnTint.fill.withAlphaComponent(0.10).cgColor)
            ctx.fillPath()
            ctx.addPath(ringPath)
            ctx.setLineWidth(4.6)
            ctx.setStrokeColor(edge)
            ctx.strokePath()
            ctx.addPath(ringPath)
            ctx.setLineWidth(2.2)
            ctx.setStrokeColor(YarnTint.fill.cgColor)
            ctx.strokePath()
        }
        // "Draw around": the loop of yarn, under the string and the ball;
        // a white edge, then the yarn, in a layer of its own so it fades as
        // one.
        if loop.count >= 2, loopAlpha > 0 {
            let path = CGMutablePath()
            path.move(to: loop[0])
            for p in loop.dropFirst() { path.addLine(to: p) }
            ctx.saveGState()
            // Under the pill, as the string is.
            clipOutPill(ctx)
            ctx.setAlpha(loopAlpha)
            ctx.beginTransparencyLayer(auxiliaryInfo: nil)
            ctx.setLineCap(.round)
            ctx.setLineJoin(.round)
            ctx.addPath(path)
            ctx.setLineWidth(5.2)
            ctx.setStrokeColor(edge)
            ctx.strokePath()
            ctx.addPath(path)
            ctx.setLineWidth(2.6)
            ctx.setStrokeColor(YarnTint.fill.cgColor)
            ctx.strokePath()
            ctx.endTransparencyLayer()
            ctx.restoreGState()
        }
        let width: CGFloat = thin ? 1.1 : 1.7
        var strandPath: CGPath?
        if strand.count >= 2 {
            let path = CGMutablePath()
            path.move(to: strand[0])
            if strand.count > 2 {
                for i in 1..<(strand.count - 1) {
                    let a = strand[i], b = strand[i + 1]
                    path.addQuadCurve(to: CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2), control: a)
                }
            }
            path.addLine(to: strand[strand.count - 1])
            strandPath = path
            ctx.saveGState()
            clipOutPill(ctx)
            ctx.setLineCap(.round)
            ctx.setLineJoin(.round)
            ctx.addPath(path)
            ctx.setLineWidth(width + 2.4)
            ctx.setStrokeColor(edge)
            ctx.strokePath()
            ctx.restoreGState()
        }
        func ballSpace() {
            ctx.translateBy(x: c.x, y: c.y - r * ballScale)
            ctx.scaleBy(x: pose.scaleX * ballScale, y: pose.scaleY * ballScale)
            ctx.translateBy(x: 0, y: r)
            ctx.rotate(by: pose.tilt + angle)
        }
        ctx.saveGState()
        ballSpace()
        ctx.setFillColor(edge)
        ctx.fillEllipse(in: CGRect(x: -r - 1.2, y: -r - 1.2, width: 2 * r + 2.4, height: 2 * r + 2.4))
        ctx.restoreGState()
        if let strandPath {
            ctx.saveGState()
            clipOutPill(ctx)
            ctx.setLineCap(.round)
            ctx.setLineJoin(.round)
            ctx.addPath(strandPath)
            ctx.setLineWidth(width)
            ctx.setStrokeColor(YarnTint.fill.cgColor)
            ctx.strokePath()
            ctx.restoreGState()
        }

        // The ball: squashed about its bottom, tilted, rolled.
        ctx.saveGState()
        ballSpace()
        let ball = CGRect(x: -r, y: -r, width: 2 * r, height: 2 * r)
        ctx.setFillColor(YarnTint.fill.cgColor)
        ctx.fillEllipse(in: ball)
        // Wound strands across it, clipped to the ball: three parallel
        // curves one way, two short ones crossing them at the side.
        ctx.addEllipse(in: ball.insetBy(dx: 0.4, dy: 0.4))
        ctx.clip()
        let lines = CGMutablePath()
        func arc(_ a: CGPoint, _ b: CGPoint, _ k: CGPoint) {
            lines.move(to: CGPoint(x: a.x * r, y: a.y * r))
            lines.addQuadCurve(to: CGPoint(x: b.x * r, y: b.y * r), control: CGPoint(x: k.x * r, y: k.y * r))
        }
        for o in [-0.62, -0.18, 0.26] as [CGFloat] {
            arc(CGPoint(x: o - 0.5, y: 1.1), CGPoint(x: o - 0.5, y: -1.1), CGPoint(x: o + 0.45, y: 0))
        }
        for o in [0.0, 0.42] as [CGFloat] {
            arc(CGPoint(x: 0.35 + o * 0.3, y: 1.1 - o), CGPoint(x: 1.1, y: 0.2 - o), CGPoint(x: 0.6 + o * 0.3, y: 0.5 - o))
        }
        ctx.addPath(lines)
        ctx.setLineWidth(1.25)
        ctx.setLineCap(.round)
        ctx.setStrokeColor(YarnTint.lines.cgColor)
        ctx.strokePath()
        ctx.restoreGState()

        ctx.endTransparencyLayer()
        ctx.restoreGState()

        // The step badge, a small coral capsule after the label.
        if let (box, text) = badgeBox() { YarnInk.badge(text.string, in: box) }

        // The label, a small dark capsule beside the ball.
        guard let (box, text) = labelBox() else { return }
        YarnInk.label(text, in: box)
    }
}

final class GhostCursorWindow {
    private let panel: GhostPanel
    private let view = GhostCursorView(frame: NSRect(origin: .zero, size: GhostCursorView.size))
    private var timer: Timer?
    private var wakeTimer: Timer?
    private var run = YarnPointer()
    /// The string tied to the cat (screen space); nil when free or reduced.
    private var line: YarnLine?
    /// The free ball's tail (screen space); nil when tied or reduced.
    private var tail: YarnString?
    private var lastTick: Double = 0
    private var lastAnchor: CGPoint?
    /// The run's display, its visible part (no menu bar, no Dock) and the
    /// run's targets (the window covers the menu bar only for one there).
    private var screen: CGRect = .zero
    private var visible: CGRect = .zero
    private var targets: [CGPoint] = []
    private var lastDirty: CGRect = .null
    /// The strand in screen space, reused every tick.
    private var buffer: [CGPoint] = []
    /// Show-me's element frame (screen space), ringed; nil when acting.
    private var ringFrame: CGRect?
    /// "Draw around": the loop (screen space), when the ball reached its
    /// start, when it was cleared; nil when none.
    private var loop: YarnLoop?
    private var loopArrivedAt: Double?
    private var loopClearedAt: Double?
    /// The loop drawn so far, reused every tick.
    private var loopBuffer: [CGPoint] = []
    /// Show-me over several steps: the previous element's frame and the
    /// arrow from it (screen space), and when the arrow started; nil: none.
    private var prevRing: CGRect?
    private var stepArrow: StepArrow?
    private var arrowAt: Double?

    /// Where the string leaves the pill for a target, and the pill's frame
    /// (screen space; YarnTie); nil while the pill is not on screen.
    var tie: ((CGPoint) -> YarnTie?)?
    /// The run's latest target: the tie faces it.
    private var aim: CGPoint = .zero

    /// The free tail at rest with motion reduced, as offsets from the ball.
    private static let stillTail: [CGPoint] = {
        let a = GhostCursorView.anchor
        return YarnString.resting(head: a, floorDepth: Yarn.radius).points.map { CGPoint(x: $0.x - a.x, y: $0.y - a.y) }
    }()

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
        buffer.reserveCapacity(YarnLine.maxPoints)
        view.strand.reserveCapacity(YarnLine.maxPoints)
    }

    private var now: Double { CACurrentMediaTime() }

    /// Where the ball is while it shows (the face in the pill watches it).
    var ballLocation: CGPoint? { run.showing ? run.position : nil }

    /// Rolls to the engine's target: out from the cat on the first of a run
    /// (from the real pointer when free), else on from where it is.
    /// `pace`: the roll takes this times its usual time (Action speed).
    func point(at target: PointerTarget, reduced: Bool, pace: Double = 1) {
        let screens = NSScreen.screens
        guard let main = screens.first else { return }
        let to = GhostCursor.tip(of: target, mainHeight: main.frame.height, screens: screens.map(\.frame))
        point(to: to, action: target.action, label: GhostCursor.label(target), reduced: reduced, pace: pace)
    }

    /// Show-me: rolls to rest just below the element (above it when there
    /// is no room), rings the element and stays. Nothing is pressed.
    func annotate(_ a: Annotation, caption: String?, reduced: Bool, pace: Double = 1) {
        let screens = NSScreen.screens
        guard let main = screens.first else { return }
        let frame = ScreenSpace.appKit(CGRect(x: a.x, y: a.y, width: a.w, height: a.h), mainHeight: main.frame.height)
        let centre = ScreenSpace.clamp(CGPoint(x: frame.midX, y: frame.midY), to: screens.map(\.frame))
        let display = screens.first { $0.frame.contains(centre) } ?? main
        let rest = ScreenSpace.clamp(ShowMe.rest(for: frame, below: frame.minY - display.visibleFrame.minY),
                                     to: [display.frame])
        // The element shown before, if any, on this display.
        let old = run.showing && loop == nil ? ringFrame : nil
        let oldScreen = screen
        let badge = StepBadge.text(step: a.step, total: a.total)
        point(to: rest, action: .focus, label: badge == nil ? caption : ShowMe.label(a), reduced: reduced, hold: true,
              pace: pace, ring: frame)
        view.badge = badge
        // An arrow from the old element to this one, inside the visible
        // part of the display (never at the menu bar or the Dock).
        guard let old, old != frame, screen == oldScreen,
              let arrow = StepArrow(from: old, to: frame, within: visible) else { return }
        prevRing = old
        stepArrow = arrow
        arrowAt = now
        targets += [CGPoint(x: old.minX, y: old.minY), CGPoint(x: old.maxX, y: old.maxY)]
        fit([CGPoint(x: old.minX - 12, y: old.minY - 12), CGPoint(x: old.maxX + 12, y: old.maxY + 12)], reset: false)
        startTimer()
    }

    /// Forgets the previous step's ring and arrow and the badge.
    private func clearSteps() {
        prevRing = nil
        stepArrow = nil
        arrowAt = nil
        view.badge = nil
        view.prevRing = nil
        view.arrow = nil
        view.arrowAlpha = 0
    }

    /// "Draw around": rolls to the start of a loop round the element and
    /// goes once round it (reduced: appears at the loop's end, the loop
    /// fades in), then stays until hidden. Nothing is pressed.
    func circle(_ c: CircleTarget, caption: String?, reduced: Bool, pace: Double = 1) {
        let screens = NSScreen.screens
        guard let main = screens.first else { return }
        circle(frame: ScreenSpace.appKit(CGRect(x: c.x, y: c.y, width: c.w, height: c.h), mainHeight: main.frame.height),
               caption: caption, reduced: reduced, pace: pace)
    }

    /// The same for a frame in AppKit space (the Settings preview's).
    func circle(frame: CGRect, caption: String?, reduced: Bool, pace: Double = 1) {
        guard let (display, area) = loopArea(for: frame) else { return }
        let centre = ScreenSpace.clamp(CGPoint(x: frame.midX, y: frame.midY), to: NSScreen.screens.map(\.frame))
        // The loop starts where the ball comes from: where it is, else the
        // cat (when on that display), else the pointer.
        var from = ballLocation ?? NSEvent.mouseLocation
        if ballLocation == nil, let a = tie?(centre)?.point, display.frame.contains(a) { from = a }
        let l = YarnLoop(frame: frame, within: area, from: from)
        point(to: reduced ? l.end : l.start, action: .focus, label: caption, reduced: reduced, hold: true,
              pace: pace, loop: l)
    }

    /// `circle_move`: the loop shown moves with its element, keeping its
    /// shape and how far it is drawn; the ball, once round, rests at its
    /// new end. Not drawn again. Still rolling to the loop: it rolls on to
    /// the new one. Nothing when no loop shows.
    func moveCircle(_ c: CircleTarget) {
        guard let old = loop, loopClearedAt == nil, panel.isVisible,
              let main = NSScreen.screens.first else { return }
        let frame = ScreenSpace.appKit(CGRect(x: c.x, y: c.y, width: c.w, height: c.h), mainHeight: main.frame.height)
        guard let (_, area) = loopArea(for: frame) else { return }
        let next = old.following(frame: frame, within: area)
        guard loopArrivedAt != nil else {
            point(to: run.reduced ? next.end : next.start, action: .focus, label: view.label, reduced: run.reduced,
                  hold: true, loop: next)
            return
        }
        loop = next
        if run.reduced { run.drag(to: next.end) }
        let b = next.box
        targets += [CGPoint(x: b.minX, y: b.minY), CGPoint(x: b.maxX, y: b.maxY)]
        fit([CGPoint(x: b.minX - 10, y: b.minY - 10), CGPoint(x: b.maxX + 10, y: b.maxY + 10)], reset: false)
        startTimer()
    }

    /// The display a loop round `frame` (AppKit space) is drawn on, and
    /// the area it keeps inside: clear of the menu bar and the Dock unless
    /// the element is there.
    private func loopArea(for frame: CGRect) -> (NSScreen, CGRect)? {
        let screens = NSScreen.screens
        guard let main = screens.first else { return nil }
        let centre = ScreenSpace.clamp(CGPoint(x: frame.midX, y: frame.midY), to: screens.map(\.frame))
        let display = screens.first { $0.frame.contains(centre) } ?? main
        return (display, display.visibleFrame.contains(centre) ? display.visibleFrame : display.frame)
    }

    /// Rolls to `to` (AppKit space): for the engine's targets and for the
    /// Settings preview's made-up spots.
    func point(to: CGPoint, action: PointerAction, label: String?, reduced: Bool, hold: Bool = false,
               pace: Double = 1, ring: CGRect? = nil, loop newLoop: YarnLoop? = nil) {
        let screens = NSScreen.screens
        guard let main = screens.first else { return }
        let frames = screens.map(\.frame)
        let t = now
        let display = screens.first { $0.frame.contains(to) } ?? main
        let onScreen = display.frame
        if run.showing && onScreen != screen {
            // Another display: one window cannot span them; start over there.
            line = nil
            tail = nil
            run = YarnPointer()
        }
        let was = run.showing
        clearSteps()
        aim = to
        let a = tie?(to)?.point
        run.point(to: to, action: action, anchor: a, pointer: NSEvent.mouseLocation, screens: frames,
                  reduced: reduced, now: t, hold: hold, pace: pace)
        ringFrame = ring
        loop = newLoop
        loopArrivedAt = nil
        loopClearedAt = nil
        guard let from = run.position else { return }
        if !was {
            line = nil
            tail = nil
            lastTick = t
            screen = onScreen
            visible = display.visibleFrame
            targets = []
        }
        targets.append(to)
        if let ring { targets += [CGPoint(x: ring.minX, y: ring.minY), CGPoint(x: ring.maxX, y: ring.maxY)] }
        if let b = newLoop?.box { targets += [CGPoint(x: b.minX, y: b.minY), CGPoint(x: b.maxX, y: b.maxY)] }
        if run.mode == .tethered, let a, !reduced {
            // Enough points for the longest the string will be.
            let n = YarnLine.pointCount(distance: max(hypot(to.x - a.x, to.y - a.y), hypot(from.x - a.x, from.y - a.y)))
            if line == nil {
                line = YarnLine(anchor: a, ball: from, count: n)
            } else if n > line!.points.count {
                line!.resample(count: n)
            }
        } else if run.mode == .free, !reduced, tail == nil {
            tail = YarnString(head: from, side: to.x >= from.x ? -1 : 1, floorDepth: Yarn.radius)
        }
        view.label = label
        var pts = [from, to]
        if run.mode == .tethered, let a { pts.append(a) }
        if let ring { pts += [CGPoint(x: ring.minX - 8, y: ring.minY - 8), CGPoint(x: ring.maxX + 8, y: ring.maxY + 8)] }
        if let b = newLoop?.box { pts += [CGPoint(x: b.minX - 10, y: b.minY - 10), CGPoint(x: b.maxX + 10, y: b.maxY + 10)] }
        fit(pts, reset: !was)
        if !panel.isVisible {
            panel.alphaValue = 0
            panel.orderFrontRegardless()
        }
        tick()
        startTimer()
    }

    /// `pointer_hide`: reels back into the cat, or fades out.
    func hide() {
        guard panel.isVisible else { return }
        // The ring goes at once; the loop fades; the ball reels back.
        ringFrame = nil
        clearSteps()
        if loop != nil, loopClearedAt == nil { loopClearedAt = now }
        run.hide(anchor: tie?(aim)?.point, now: now)
        startTimer()
    }

    /// The display the ball would use now: the pill's when it is shown,
    /// else the one under the pointer.
    var previewScreen: NSScreen? {
        if let p = tie?(.zero)?.pill, let s = NSScreen.screens.first(where: { $0.frame.contains(CGPoint(x: p.midX, y: p.midY)) }) {
            return s
        }
        let m = NSEvent.mouseLocation
        return NSScreen.screens.first { $0.frame.contains(m) } ?? NSScreen.main
    }

    /// The loop of "draw around" while it is held (screen space), for the
    /// X that closes the drawings; nil when none or going.
    var heldLoopBox: CGRect? {
        guard panel.isVisible, loopClearedAt == nil, let l = loop else { return nil }
        return l.box
    }

    /// The pill moved, resized, showed or hid: follow it.
    func anchorChanged() {
        guard panel.isVisible, run.mode == .tethered else { return }
        startTimer()
    }

    private func startTimer() {
        wakeTimer?.invalidate()
        wakeTimer = nil
        guard timer == nil else { return }
        lastTick = now
        timer = Timer.scheduledTimer(withTimeInterval: 1.0 / 120, repeats: true) { [weak self] _ in self?.tick() }
    }

    private func stop() {
        timer?.invalidate()
        timer = nil
        wakeTimer?.invalidate()
        wakeTimer = nil
        panel.orderOut(nil)
        line = nil
        tail = nil
        lastDirty = .null
        run = YarnPointer()
        targets = []
        ringFrame = nil
        view.ring = nil
        view.occluder = nil
        loop = nil
        loopArrivedAt = nil
        loopClearedAt = nil
        view.loop = []
        view.loopBox = nil
        clearSteps()
    }

    /// Sizes the window to cover `points` with room for the sag, the ball
    /// and the label, on the run's display; grown, never shrunk, mid-run.
    private func fit(_ points: [CGPoint], reset: Bool) {
        guard var box = points.first.map({ CGRect(origin: $0, size: .zero) }) else { return }
        for p in points.dropFirst() { box = box.union(CGRect(origin: p, size: .zero)) }
        let sag = YarnLine.sag(distance: hypot(box.width, box.height)) + 50
        box = CGRect(x: box.minX - 220, y: box.minY - sag - 30, width: box.width + 440, height: box.height + sag + 70)
        if !reset { box = box.union(panel.frame) }
        if !screen.isEmpty { box = YarnWindowArea.clip(box, frame: screen, visible: visible, targets: targets) }
        guard !box.isNull, box.width >= 1, box.height >= 1 else { return }
        box = box.integral
        guard box != panel.frame else { return }
        panel.setFrame(box, display: false)
        view.frame = NSRect(origin: .zero, size: box.size)
        lastDirty = .null
        view.needsDisplay = true
    }

    private func tick() {
        let t = now
        let dt = t - lastTick
        lastTick = t
        let t0 = tie?(aim)
        let a = t0?.point
        // The string keeps out of the pill (just inside its edge, so the
        // tie point itself is outside).
        let avoid = t0?.pill.insetBy(dx: -0.5, dy: -0.5)
        let wasTethered = run.mode == .tethered
        var f = run.tick(now: t, anchor: a)
        if f.gone { return stop() }
        if a != nil { lastAnchor = a }
        // "Draw around": once at the loop's start the ball goes round it,
        // the yarn drawn behind it.
        var loopMoving = false
        // While the loop is laid, the string from the cat ends at the loop's
        // start (the loop is the rest of the yarn), not across the element.
        var stringEnd: CGPoint?
        loopBuffer.removeAll(keepingCapacity: true)
        if let l = loop {
            if loopArrivedAt == nil, run.phase == .arrived { loopArrivedAt = t }
            let since = loopArrivedAt.map { t - $0 }
            let cleared = loopClearedAt.map { t - $0 }
            if let since {
                let u = YarnCircleTiming.progress(sinceArrived: since, reduced: run.reduced)
                if cleared == nil, !run.reduced {
                    run.drag(to: l.point(at: u))
                    if let p = run.position { f.position = p }
                    stringEnd = l.start
                }
                l.drawn(upTo: u, into: &loopBuffer)
            }
            loopMoving = YarnCircleTiming.animating(sinceArrived: since, sinceCleared: cleared, reduced: run.reduced)
            view.loopAlpha = YarnCircleTiming.alpha(sinceArrived: since, sinceCleared: cleared, reduced: run.reduced)
        }
        // Show-me's previous step: the arrow drawn in, held, faded with the
        // old ring.
        var arrowMoving = false
        if let at = arrowAt {
            let since = t - at
            if StepArrowTiming.animating(since: since) {
                arrowMoving = true
                view.arrowProgress = StepArrowTiming.progress(since: since, reduced: run.reduced)
                view.arrowAlpha = StepArrowTiming.alpha(since: since)
            } else {
                prevRing = nil
                stepArrow = nil
                arrowAt = nil
                view.arrowAlpha = 0
            }
        }
        let ball = CGPoint(x: f.position.x + f.pose.shift, y: f.position.y + f.pose.lift)
        var settling = false
        buffer.removeAll(keepingCapacity: true)
        view.thin = false
        if run.mode == .tethered, let a {
            if run.reduced {
                view.thin = true
                buffer.append(a)
                buffer.append(ball)
            } else {
                if line == nil {
                    line = YarnLine(anchor: a, ball: ball, count: YarnLine.pointCount(distance: hypot(ball.x - a.x, ball.y - a.y)))
                }
                line!.step(anchor: a, ball: stringEnd ?? ball, dt: dt, avoid: avoid)
                settling = !line!.atRest
                buffer.append(contentsOf: line!.points)
            }
        } else {
            line = nil
            if run.reduced {
                for p in GhostCursorWindow.stillTail { buffer.append(CGPoint(x: ball.x + p.x, y: ball.y + p.y)) }
            } else {
                if tail == nil {
                    // Gone free mid-run (the pill hid): the tail lies on the
                    // side the cat was.
                    let side: CGFloat = wasTethered && (lastAnchor?.x ?? ball.x) > ball.x ? 1 : -1
                    tail = YarnString(head: ball, side: side, floorDepth: Yarn.radius)
                }
                tail!.step(head: ball, dt: dt)
                settling = !tail!.atRest
                buffer.append(contentsOf: tail!.points)
            }
        }

        // Keep it all inside the window (the pill may have been dragged).
        var need = CGRect(origin: f.position, size: .zero).insetBy(dx: -24, dy: -24)
        for p in buffer { need = need.union(CGRect(origin: p, size: .zero)) }
        if !panel.frame.contains(need) { fit(buffer + [f.position], reset: false) }

        let o = panel.frame.origin
        view.ballAt = CGPoint(x: f.position.x - o.x, y: f.position.y - o.y)
        view.ballScale = f.scale
        view.pose = f.pose
        view.angle = run.angle
        view.strand.removeAll(keepingCapacity: true)
        for p in buffer { view.strand.append(CGPoint(x: p.x - o.x, y: p.y - o.y)) }
        view.ring = ringFrame.map { $0.offsetBy(dx: -o.x, dy: -o.y) }
        view.prevRing = prevRing.map { $0.offsetBy(dx: -o.x, dy: -o.y) }
        view.arrow = stepArrow.map {
            StepArrow(start: CGPoint(x: $0.start.x - o.x, y: $0.start.y - o.y),
                      end: CGPoint(x: $0.end.x - o.x, y: $0.end.y - o.y))
        }
        view.loop.removeAll(keepingCapacity: true)
        for p in loopBuffer { view.loop.append(CGPoint(x: p.x - o.x, y: p.y - o.y)) }
        view.loopBox = loop?.box.offsetBy(dx: -o.x, dy: -o.y)
        view.occluder = run.mode == .tethered ? t0?.pill.offsetBy(dx: -o.x, dy: -o.y) : nil
        let dirty = view.drawnBounds()
        view.setNeedsDisplay(lastDirty.isNull ? dirty : dirty.union(lastDirty))
        lastDirty = dirty
        panel.alphaValue = f.alpha

        // Nothing moves: sleep until the next deadline (or a new message).
        if !f.animating && !settling && !loopMoving && !arrowMoving {
            timer?.invalidate()
            timer = nil
            if let wake = f.wake {
                wakeTimer?.invalidate()
                wakeTimer = Timer.scheduledTimer(withTimeInterval: max(wake - t, 0) + 0.01, repeats: false) { [weak self] _ in
                    self?.startTimer()
                }
            }
        }
    }
}
