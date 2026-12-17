// The command field: the main input surface, in one of two forms that share
// this one panel and one CommandFieldModel (one submit path):
//
// - The request pill (default, "Show request pill" in the menu): a small
//   capsule (about 168 x 30 pt) that is always on screen, on every Space and
//   over full-screen apps. It does not take focus by existing. A click on it
//   or the shortcut (default Option+Space) expands it to a one-line field
//   (320 pt) that takes typing; after Return or Esc it collapses again. It
//   shows no mode badge: real input is the normal case and shows nothing;
//   dry run shows a dashed outline and "dry run" in the placeholder, so it
//   cannot be taken for real. The mode is switched in Settings and the
//   menu (the menu bar's REAL indicator stays).
//   There is one pill and everything about a request shows in it (PillFace):
//   while the talk key is held a pulsing microphone and "Listening…", then
//   the user's words (quoted, dimmer; corrected words marked), then an
//   arrow and what Reflex does, "“switch back” → Back to Grok", a spinner while the engine works ("Looking for …",
//   "Thinking…"), then done or failed and notices. The pill widens to fit
//   the line (PillGeometry.lineWidth) and narrows back when it hides;
//   RequestDisplay decides the text and how long it stays, and nothing
//   stays after a request ended. Typing wins: an open field shows the field,
//   and the line comes back when it closes. The engine being down shows in
//   the pill too, with a Restart button.
//   When the user hid the pill, a request still shows in the same pill
//   (PillPresence.transient): it comes back compact at its last spot for as
//   long as the request has a line or a prompt, then leaves again, so a
//   hidden pill stays hidden between requests.
//   The engine's confirm prompt ("Did you mean: …?") is attached above the
//   pill too: Return or a spoken yes says yes, Esc or no says no, a ring shows the countdown. Its
//   text wraps and is never cut; it grows to fit (ConfirmFit) or, if too
//   long, showConfirm returns false and the separate panel is used. Yes is
//   refused until every word is on screen. It
//   takes key while open and, like submit, gives the keyboard back before
//   the answer is sent (ConfirmPrompt decides the order).
//   Drag it anywhere on its background; the spot is remembered and kept on
//   a screen. Hover fades in a small x at its top-left that hides the pill
//   (the shortcut or the menu brings it back); HoverClose decides, from the
//   real pointer location, each time anything changes, so it shows exactly
//   while the pointer is over the pill or the x. Right-click has Hide pill,
//   Reset position and Permissions….
//
//   Motion (all visual, never delaying input or text, shorter or off with
//   Reduce Motion or "Reduce animations"; timings in Motion): the pill
//   scales in from the cursor and out when hidden; a glow breathes while
//   the talk key is held; new words fade up as they are heard; a shimmer
//   runs while a request works; a check and a short green glow on success,
//   a shake and a red glow on failure; a line fades in as the pill widens;
//   the confirm prompt springs in; the countdown ring depletes smoothly.
// - The pop-up (pill hidden, e.g. Edit last transcript): the same field,
//   expanded, near the top of the active screen; gone after Return or Esc.
//
// The panel is non-activating: Reflex never becomes the active app, so the
// app that was in front stays in front and is the target of the request.
// Up and Down recall recent lines (in memory only, in CommandFieldModel;
// nothing typed is written anywhere).
//
// What to do is CommandFieldModel's answer; this class performs the effects
// in the order given. On submit: close (the panel is ordered out, so it is
// no longer key and the front app has its keyboard back), resign key, send,
// and only then the pill is ordered front again, collapsed and unfocused.
// The send is refused if the panel is somehow still visible or key, so
// input the engine delivers can never land in this field.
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

/// The pill's surface outside the text: a drag moves the window, a click
/// (no movement) is reported with where it was (PillClick decides: it
/// expands a collapsed pill), a right-click shows the pill's menu. The
/// drag is tracked here rather than left to the window server, so it works
/// the same on a non-activating panel that is not key.
private class DragSurfaceBase: NSView {
    var onClick: (NSPoint) -> Void = { _ in }
    var onDragEnd: () -> Void = {}
    /// A drag started (true) or ended (false).
    var onDragging: (Bool) -> Void = { _ in }
    var onMenu: (NSEvent, NSView) -> Void = { _, _ in }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        guard let window else { return }
        let start = NSEvent.mouseLocation
        let at = convert(event.locationInWindow, from: nil)
        let origin = window.frame.origin
        var moved = false
        window.trackEvents(matching: [.leftMouseDragged, .leftMouseUp], timeout: .infinity,
                           mode: .eventTracking) { e, stop in
            guard let e else { return }
            if e.type == .leftMouseUp {
                stop.pointee = true
                return
            }
            let now = NSEvent.mouseLocation
            let dx = now.x - start.x, dy = now.y - start.y
            if moved || abs(dx) + abs(dy) > 3 {
                if !moved { onDragging(true) }
                moved = true
                window.setFrameOrigin(NSPoint(x: origin.x + dx, y: origin.y + dy))
            }
        }
        if moved { onDragging(false) }
        moved ? onDragEnd() : onClick(at)
    }

    override func rightMouseDown(with event: NSEvent) { onMenu(event, self) }
}

private final class DragSurface: DragSurfaceBase {}

/// The text field. Collapsed, it lets clicks through to the surface (which
/// expands the pill) so it never swallows a drag; expanded, it takes them.
private final class PillField: NSTextField {
    var takesMouse = false
    override func hitTest(_ point: NSPoint) -> NSView? { takesMouse ? super.hitTest(point) : nil }
}

/// A label that lets clicks through to the surface.
private final class PassThroughLabel: NSTextField {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// The line's views inside the pill (glyph and text); clicks go through.
private final class PassThroughView: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// The return-key mark at the pill's right: Return sends the request.
private final class GlyphView: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        // The symbol in the secondary label colour, resolved in this view's
        // appearance (a palette colour, so no template tinting is needed).
        let color = NSColor.secondaryLabelColor.usingColorSpace(.deviceRGB) ?? .gray
        let config = NSImage.SymbolConfiguration(pointSize: bounds.height * 0.72, weight: .semibold)
            .applying(NSImage.SymbolConfiguration(paletteColors: [color]))
        guard let symbol = NSImage(systemSymbolName: "return", accessibilityDescription: "Return sends")?
            .withSymbolConfiguration(config) else { return }
        let size = symbol.size
        symbol.draw(in: NSRect(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2,
                               width: size.width, height: size.height))
    }
}

/// The corner radius of the pill's shape: a capsule at its usual height,
/// a rounded rectangle with the same corners when it grew for a reply.
private func pillRadius(_ r: NSRect, extra: CGFloat = 0) -> CGFloat {
    min(r.height / 2, PillGeometry.collapsed.height / 2 + extra)
}

/// A reply's text: selectable (and so copyable), wrapped, cut at the last
/// shown line. Esc while it has the keyboard dismisses the reply.
private final class ReplyLabel: NSTextField {
    var onEscape: () -> Void = {}
    override func cancelOperation(_ sender: Any?) { onEscape() }
}

/// Dry run's mark: a quiet dashed outline round the pill (real input, the
/// normal case, has none). Drawn, so it renders offscreen too.
private final class DryOutline: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        let r = bounds.insetBy(dx: 1, dy: 1)
        let path = NSBezierPath(roundedRect: r, xRadius: pillRadius(r), yRadius: pillRadius(r))
        path.lineWidth = 1
        path.setLineDash([3.5, 3], count: 2, phase: 0)
        NSColor.secondaryLabelColor.withAlphaComponent(0.55).setStroke()
        path.stroke()
    }
}

/// A soft glow round the pill, drawn as fading rings outside it (nothing
/// under the glass). `strength` is its alpha; the colour says the state.
private final class GlowView: NSView {
    var color: NSColor = .systemRed { didSet { needsDisplay = true } }
    var strength: CGFloat = 0 { didSet { if strength != oldValue { needsDisplay = true } } }
    /// The capsule the glow surrounds, in this view's coordinates.
    var capsule: NSRect = .zero { didSet { needsDisplay = true } }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        guard strength > 0.01, capsule.width > 0 else { return }
        let rings = 7
        for i in 0..<rings {
            let d = CGFloat(i) + 0.5
            let r = capsule.insetBy(dx: -d, dy: -d)
            let path = NSBezierPath(roundedRect: r, xRadius: pillRadius(r, extra: d), yRadius: pillRadius(r, extra: d))
            path.lineWidth = 1.2
            let fall = 1 - CGFloat(i) / CGFloat(rings)
            color.withAlphaComponent(0.5 * strength * fall * fall).setStroke()
            path.stroke()
        }
        // A bright edge on the pill itself.
        let edge = NSBezierPath(roundedRect: capsule.insetBy(dx: 0.5, dy: 0.5),
                                xRadius: pillRadius(capsule), yRadius: pillRadius(capsule))
        edge.lineWidth = 1
        color.withAlphaComponent(0.8 * strength).setStroke()
        edge.stroke()
    }
}

/// The working shimmer: a soft band that sweeps across the pill. `phase`
/// is the band's centre as a fraction of the width (Motion.shimmer).
private final class ShimmerView: NSView {
    var phase: CGFloat? { didSet { needsDisplay = true } }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        guard let phase else { return }
        let b = bounds
        NSGraphicsContext.saveGraphicsState()
        NSBezierPath(roundedRect: b, xRadius: pillRadius(b), yRadius: pillRadius(b)).addClip()
        let c = b.minX + b.width * phase
        let band = b.width * 0.22
        let tint = NSColor(calibratedRed: 0.55, green: 0.45, blue: 1.0, alpha: 1)
        let g = NSGradient(colors: [tint.withAlphaComponent(0), tint.withAlphaComponent(0.26), tint.withAlphaComponent(0)])
        g?.draw(in: NSRect(x: c - band, y: b.minY, width: 2 * band, height: b.height), angle: 0)
        NSGraphicsContext.restoreGraphicsState()
    }
}

/// The success check before the pill's line.
private final class CheckGlyph: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        let conf = NSImage.SymbolConfiguration(pointSize: 11.5, weight: .semibold)
            .applying(NSImage.SymbolConfiguration(paletteColors: [.white, .systemGreen]))
        guard let img = NSImage(systemSymbolName: "checkmark.circle.fill", accessibilityDescription: "Done")?
            .withSymbolConfiguration(conf) else { return }
        let s = img.size
        img.draw(in: NSRect(x: bounds.midX - s.width / 2, y: bounds.midY - s.height / 2,
                            width: s.width, height: s.height))
    }
}

/// The x shown at the pill's top-left on hover: it fades in and out, and
/// takes clicks only while shown.
private final class CloseDot: NSView {
    var onPress: () -> Void = {}
    private(set) var shown = false
    private var pressedIn = false
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func hitTest(_ point: NSPoint) -> NSView? { shown ? super.hitTest(point) : nil }
    override func mouseDown(with event: NSEvent) {
        pressedIn = true
        needsDisplay = true
    }
    override func mouseUp(with event: NSEvent) {
        let inside = bounds.contains(convert(event.locationInWindow, from: nil))
        pressedIn = false
        needsDisplay = true
        if inside { onPress() }
    }
    override func resetCursorRects() { addCursorRect(bounds, cursor: .pointingHand) }

    /// Fades in or out (at once when `animated` is false).
    func set(shown on: Bool, animated: Bool) {
        guard on != shown || (!animated && alphaValue != (on ? 1 : 0)) else { return }
        shown = on
        isHidden = false
        if animated {
            NSAnimationContext.runAnimationGroup { ctx in
                ctx.duration = on ? Motion.fadeIn : Motion.fadeOut
                ctx.timingFunction = CAMediaTimingFunction(name: .easeOut)
                animator().alphaValue = on ? 1 : 0
            }
        } else {
            alphaValue = on ? 1 : 0
        }
        window?.invalidateCursorRects(for: self)
    }

    override func draw(_ dirtyRect: NSRect) {
        let r = bounds.insetBy(dx: 1, dy: 1)
        let circle = NSBezierPath(ovalIn: r)
        (pressedIn ? NSColor.controlBackgroundColor.blended(withFraction: 0.2, of: .labelColor) ?? .controlBackgroundColor
                   : NSColor.windowBackgroundColor).setFill()
        circle.fill()
        NSColor.labelColor.withAlphaComponent(0.25).setStroke()
        circle.lineWidth = 0.75
        circle.stroke()
        let x = NSBezierPath()
        let i = r.insetBy(dx: r.width * 0.32, dy: r.height * 0.32)
        x.move(to: NSPoint(x: i.minX, y: i.minY)); x.line(to: NSPoint(x: i.maxX, y: i.maxY))
        x.move(to: NSPoint(x: i.minX, y: i.maxY)); x.line(to: NSPoint(x: i.maxX, y: i.minY))
        x.lineWidth = 1.4
        x.lineCapStyle = .round
        NSColor.labelColor.withAlphaComponent(0.75).setStroke()
        x.stroke()
    }
}

/// A solid capsule, for offscreen renders (glass and vibrancy do not render
/// offscreen). Drawn, so it also shows in cacheDisplay.
private final class SolidCapsule: NSView {
    var radius: CGFloat = 15
    override func draw(_ dirtyRect: NSRect) {
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: radius, yRadius: radius)
        NSColor(name: nil) { a in
            a.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                ? NSColor(calibratedWhite: 0.17, alpha: 0.96) : NSColor(calibratedWhite: 0.98, alpha: 0.96)
        }.setFill()
        path.fill()
        NSColor.labelColor.withAlphaComponent(0.12).setStroke()
        path.lineWidth = 0.75
        path.stroke()
    }
}

/// A rounded piece of glass: Liquid Glass (NSGlassEffectView) on macOS 26
/// and later, a vibrancy view with the same shape below that. Used by the
/// pill (a capsule) and the onboarding window.
func glassCapsule(content: NSView, radius: CGFloat) -> NSView {
    if #available(macOS 26, *) {
        let glass = NSGlassEffectView()
        glass.cornerRadius = radius
        glass.style = .regular
        glass.contentView = content
        return glass
    }
    let fx = NSVisualEffectView()
    fx.material = .hudWindow
    fx.blendingMode = .behindWindow
    fx.state = .active
    fx.wantsLayer = true
    fx.layer?.cornerRadius = radius
    fx.layer?.masksToBounds = true
    content.frame = fx.bounds
    content.autoresizingMask = [.width, .height]
    fx.addSubview(content)
    return fx
}

/// Three dots that pulse while the engine works (a progress line).
private final class SpinnerView: NSView {
    var phase = 0 { didSet { needsDisplay = true } }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        let d: CGFloat = 3.6
        let gap: CGFloat = 2.6
        let total = 3 * d + 2 * gap
        var x = bounds.midX - total / 2
        for i in 0..<3 {
            let a: CGFloat = i == phase % 3 ? 0.95 : 0.35
            NSColor.labelColor.withAlphaComponent(a).setFill()
            NSBezierPath(ovalIn: NSRect(x: x, y: bounds.midY - d / 2, width: d, height: d)).fill()
            x += d + gap
        }
    }
}

/// A microphone glyph that pulses while the talk key is held. It shows no
/// level: the pulse only says the microphone is open.
private final class MicGlyph: NSView {
    var alpha: CGFloat = 1 { didSet { needsDisplay = true } }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        let red = NSColor.systemRed.withAlphaComponent(alpha)
        let conf = NSImage.SymbolConfiguration(pointSize: 11, weight: .semibold)
            .applying(NSImage.SymbolConfiguration(paletteColors: [red]))
        guard let img = NSImage(systemSymbolName: "mic.fill", accessibilityDescription: "Listening")?
            .withSymbolConfiguration(conf) else { return }
        let s = img.size
        img.draw(in: NSRect(x: bounds.midX - s.width / 2, y: bounds.midY - s.height / 2,
                            width: s.width, height: s.height))
    }
}

/// The countdown ring of the attached confirm prompt.
private final class RingView: NSView {
    var fraction: CGFloat = 1 { didSet { if fraction != oldValue { needsDisplay = true } } }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func draw(_ dirtyRect: NSRect) {
        let r = bounds.insetBy(dx: 2, dy: 2)
        let track = NSBezierPath(ovalIn: r)
        track.lineWidth = 2.2
        NSColor.labelColor.withAlphaComponent(0.15).setStroke()
        track.stroke()
        let arc = NSBezierPath()
        let c = NSPoint(x: r.midX, y: r.midY)
        arc.appendArc(withCenter: c, radius: r.width / 2, startAngle: 90, endAngle: 90 - 360 * fraction, clockwise: true)
        arc.lineWidth = 2.2
        arc.lineCapStyle = .round
        // Calm, then orange near the end.
        (CountdownTint.of(remaining: Double(fraction)) == .warning ? NSColor.systemOrange : NSColor.controlAccentColor).setStroke()
        arc.stroke()
    }
}

/// A small drawn button with its key ("Yes ⏎", "No esc"), so it renders
/// offscreen too. A click answers; the keys work without clicking.
private final class KeyButton: NSView {
    let title: String
    let key: String
    let prominent: Bool
    var onPress: () -> Void = {}
    init(title: String, key: String, prominent: Bool) {
        self.title = title
        self.key = key
        self.prominent = prominent
        super.init(frame: .zero)
    }
    required init?(coder: NSCoder) { fatalError("not used") }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { onPress() }
    var fittingWidth: CGFloat { label.size().width + 20 }
    private var label: NSAttributedString {
        let s = NSMutableAttributedString(string: title, attributes: [
            .font: NSFont.systemFont(ofSize: 11, weight: .semibold),
            .foregroundColor: prominent ? NSColor.white : NSColor.labelColor,
        ])
        s.append(NSAttributedString(string: "  " + key, attributes: [
            .font: NSFont.systemFont(ofSize: 10, weight: .medium),
            .foregroundColor: prominent ? NSColor.white.withAlphaComponent(0.75) : NSColor.secondaryLabelColor,
        ]))
        return s
    }
    override func draw(_ dirtyRect: NSRect) {
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5),
                                xRadius: bounds.height / 2, yRadius: bounds.height / 2)
        if prominent {
            NSGradient(starting: NSColor(calibratedRed: 0.43, green: 0.36, blue: 0.98, alpha: 1),
                       ending: NSColor(calibratedRed: 0.30, green: 0.22, blue: 0.82, alpha: 1))?.draw(in: path, angle: -90)
        } else {
            NSColor.labelColor.withAlphaComponent(0.08).setFill()
            path.fill()
            NSColor.labelColor.withAlphaComponent(0.15).setStroke()
            path.lineWidth = 0.75
            path.stroke()
        }
        let l = label
        let size = l.size()
        l.draw(at: NSPoint(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2))
    }
}

/// The confirm prompt's content: takes key while open so Return and Esc
/// answer without a click.
private final class ConfirmView: DragSurfaceBase {
    var onAnswer: (Bool) -> Void = { _ in }
    override var acceptsFirstResponder: Bool { true }
    override func keyDown(with event: NSEvent) {
        switch event.keyCode {
        case 36, 76: onAnswer(true)   // Return, Enter
        case 53: onAnswer(false)      // Esc
        default: super.keyDown(with: event)
        }
    }
    override func cancelOperation(_ sender: Any?) { onAnswer(false) }
}

/// The panel's root: lays the pill, the prompt and the close button out
/// from its current size (also during a resize animation), and reports
/// every pointer event and every tracking-area rebuild, so the close button
/// is decided again from where the pointer really is (HoverClose).
///
/// Why that matters: the tracking area is rebuilt whenever the panel
/// changes size (a line widens or narrows the pill, the field expands or
/// collapses, the prompt comes and goes). A pointer that the old area had
/// inside and that the new, smaller area does not contain never gets an
/// "exited" event, so a button that only listened for exits stayed on.
private final class PillRoot: NSView {
    var layoutPill: () -> Void = {}
    var onPointer: () -> Void = {}
    private var area: NSTrackingArea?

    override func resizeSubviews(withOldSize oldSize: NSSize) { layoutPill() }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let area { removeTrackingArea(area) }
        // Moved as well as entered: a pill that appears under the pointer
        // gets no "entered", and should still show its x.
        let a = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .mouseMoved, .activeAlways, .inVisibleRect],
                               owner: self, userInfo: nil)
        addTrackingArea(a)
        area = a
        onPointer()
    }

    override func mouseEntered(with event: NSEvent) { onPointer() }
    override func mouseMoved(with event: NSEvent) { onPointer() }
    override func mouseExited(with event: NSEvent) { onPointer() }
}

final class TypePanel: NSObject, NSWindowDelegate, NSTextFieldDelegate {
    private let panel: CommandPanelWindow
    private let root = PillRoot()
    private let field = PillField(string: "")
    private let glyph = GlyphView()
    private let dryOutline = DryOutline()
    private let glow = GlowView()
    private let shimmer = ShimmerView()
    private let check = CheckGlyph()
    /// The mode: dry run shows a dashed outline and says so in the
    /// placeholder; real input shows nothing.
    private var mode: Mode = .dryRun
    private let surface = DragSurface()
    /// The line's glyphs and text, inside the pill.
    private let lineView = PassThroughView()
    /// The microphone, dots and check before a line (when the face is off).
    private let glyphBox = PassThroughView()
    /// Reflex's face at the pill's leading edge (Buddy decides its look).
    private let buddy = BuddyView()
    private var buddyExpression: BuddyExpression = .idle
    private var buddyStart: Double = 0
    private var wordsAt: Double?
    private var nextBlink: Double = 0
    private var blinkStart: Double?
    private var buddyTimer: Timer?
    /// Offscreen renders set the face's expression and whether it shows.
    private var renderBuddy: BuddyExpression?
    /// Offscreen renders: where the face's eyes look (toward the yarn ball).
    private var renderWatch: CGVector?
    /// Where Reflex's yarn ball is on screen while it shows (the face
    /// watches it); nil when it is not shown.
    var ballLocation: (() -> CGPoint?)?
    /// The pill moved, resized, showed or hid (the yarn string follows).
    var onYarnAnchorChanged: (() -> Void)?
    private var renderFace: Bool?
    private let resultLabel = PassThroughLabel(labelWithString: "")
    private let restartButton = NSButton(title: "Restart engine", target: nil, action: nil)
    private let closeDot = CloseDot()
    private let spinner = SpinnerView()
    private let mic = MicGlyph()
    // The reply face (an answer from Reflex): text, its x, "More".
    private let replyView = NSView()
    private let replyLabel = ReplyLabel(wrappingLabelWithString: "")
    private let replyClose = CloseDot()
    private let replyMore = NSButton(title: "", target: nil, action: nil)
    private var replyCard = ReplyCard()
    private var replyLayout: ReplyFit.Layout?
    private var replyTimer: Timer?
    private var escMonitors: [Any] = []
    private static let replyFont = NSFont.systemFont(ofSize: 12.5)
    /// A reply left the pill (its x, Esc, the next request, its time).
    var onReplyDismissed: (Reply, ReplyDismissal) -> Void = { _, _ in }
    /// "More in History" on a reply that is cut.
    var onReplyMore: (Reply) -> Void = { _ in }
    private let confirmContent = ConfirmView()
    private let confirmQuestion = PassThroughLabel(labelWithString: "")
    private let confirmDetail = PassThroughLabel(labelWithString: "")
    private let ring = RingView()
    private let yesButton = KeyButton(title: "Yes", key: "⏎", prominent: true)
    private let noButton = KeyButton(title: "No", key: "esc", prominent: false)
    private let pill: NSView
    private let confirmRow: NSView
    private var confirmModel = ConfirmPrompt()
    /// The attached prompt's size and text heights (ConfirmFit).
    private var confirmLayout: (size: CGSize, question: CGFloat, detail: CGFloat) =
        (PillGeometry.confirmSize, 16, 14)
    private static let confirmHint = "Return or say yes · Esc or say no"
    private var confirmTimer: Timer?
    /// Offscreen renders set the countdown without a clock.
    private var renderRing: CGFloat?
    private var lineStyle: LineStyle = .normal
    private var currentLine: DisplayLine?
    private var spinnerTimer: Timer?
    /// The live transcript last shown, for fading in only the new words.
    private var lastPartial: String?
    private var flowTimer: Timer?
    /// The success or failure glow fading out.
    private var settleTimer: Timer?
    /// The next showPill brings the pill back from hidden: it scales in.
    private var appearPending = false
    /// The next close hides the pill: it scales out instead of vanishing.
    private var hidePending = false
    /// Bumped by every appear or hide, so a stale hide does not order out.
    private var visibilityGeneration = 0
    private(set) var model = CommandFieldModel()
    private let renderMode: Bool

    private var engineDown = false
    /// A line about a request is shown in the pill.
    private var resultShown = false
    private var resultGeneration = 0
    /// The line's width holds across a quick run of commands (WidthHold).
    private var widthHold = WidthHold()
    private var lineFloor: CGFloat = 0
    /// Offscreen: show a success line as settled (dimmed, no cue).
    private var renderSettled = false
    /// The pill is being dragged: no close button meanwhile.
    private var dragging = false
    /// The pill is on its way out: no close button.
    private var leaving = false
    /// Re-checks the close button while it is shown (HoverClose).
    private var hoverTimer: Timer?
    /// The presence last acted on (syncPresence).
    private var shownPresence: PillPresence = .hidden
    /// Effect lists are applied as one unit; the presence is synced once
    /// after the outermost (EffectBatch).
    private var batch = EffectBatch()
    /// Offscreen renders set the expanded look without focusing anything.
    private var renderExpanded: Bool?

    /// Delivers a submitted line to the engine. Called only after the panel
    /// is closed and no longer key.
    var send: (ShellMessage) -> Void = { _ in }
    /// The user pressed Restart engine.
    var onRestart: () -> Void = {}
    /// The close button or Hide pill in the pill's menu.
    var onHide: () -> Void = {}
    /// Permissions… in the pill's menu.
    var onPermissions: () -> Void = {}
    /// Settings… in the pill's right-click menu.
    var onSettings: () -> Void = {}
    /// The line was clicked and has an action (open Microphone settings).
    var onLineAction: (LineAction) -> Void = { _ in }
    /// A line hid after its time (RequestDisplay forgets it).
    var onLineHidden: (DisplayLine) -> Void = { _ in }
    /// Sends the confirm prompt's answer. Called only after the prompt is
    /// hidden and the panel is no longer key.
    var onConfirmSend: (ShellMessage) -> Void = { _ in }
    /// The attached prompt is on screen: its id and whether every word is
    /// (the engine then allows a spoken yes by the same rule as Return).
    var onConfirmShown: (UInt64, Bool) -> Void = { _, _ in }
    /// The shortcut as shown in the tooltip ("⌥Space").
    var shortcut = HotKeySpec.default.display { didSet { refreshTooltip() } }

    private static let anchorKey = "requestPillAnchor"

    init(renderMode: Bool = false) {
        self.renderMode = renderMode
        panel = CommandPanelWindow(
            contentRect: NSRect(origin: .zero, size: PillGeometry.panelSize(expanded: false, above: nil)),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: true)

        // The pill: field and return mark, on the drag surface.
        field.placeholderString = "Ask Reflex"
        field.font = .systemFont(ofSize: 12.5)
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.lineBreakMode = .byTruncatingTail
        surface.addSubview(glyph)
        surface.addSubview(field)
        surface.addSubview(lineView)
        surface.addSubview(restartButton)
        let radius = PillGeometry.collapsed.height / 2
        if renderMode {
            let solid = SolidCapsule()
            solid.radius = radius
            surface.frame = solid.bounds
            surface.autoresizingMask = [.width, .height]
            solid.addSubview(surface)
            pill = solid
        } else {
            pill = glassCapsule(content: surface, radius: radius)
        }

        // The line, in the pill: glyph (microphone, dots, check) and text.
        resultLabel.font = .systemFont(ofSize: 12)
        resultLabel.lineBreakMode = .byTruncatingTail
        resultLabel.maximumNumberOfLines = 1
        restartButton.controlSize = .mini
        restartButton.bezelStyle = .inline
        restartButton.font = .systemFont(ofSize: 10, weight: .medium)
        restartButton.sizeToFit()
        restartButton.isHidden = true
        lineView.wantsLayer = true
        lineView.isHidden = true
        lineView.addSubview(resultLabel)
        lineView.addSubview(glyphBox)
        closeDot.isHidden = true
        glyphBox.addSubview(spinner)
        spinner.isHidden = true
        glyphBox.addSubview(mic)
        mic.isHidden = true
        glyphBox.addSubview(check)
        check.isHidden = true
        surface.addSubview(buddy)

        // The reply: wraps to at most three lines, selectable.
        replyLabel.font = TypePanel.replyFont
        replyLabel.textColor = .labelColor
        replyLabel.isSelectable = true
        replyLabel.isEditable = false
        replyLabel.allowsEditingTextAttributes = false
        replyLabel.maximumNumberOfLines = ReplyFit.maxLines
        replyLabel.lineBreakMode = .byWordWrapping
        replyLabel.cell?.wraps = true
        replyLabel.cell?.truncatesLastVisibleLine = true
        replyMore.isBordered = false
        replyMore.attributedTitle = NSAttributedString(string: "More in History ›", attributes: [
            .font: NSFont.systemFont(ofSize: 10.5, weight: .medium), .foregroundColor: NSColor.controlAccentColor])
        replyMore.sizeToFit()
        replyMore.isHidden = true
        replyMore.toolTip = "The whole answer, in the History window."
        replyClose.toolTip = "Dismiss (Esc)"
        for v in [replyLabel, replyMore, replyClose] as [NSView] { replyView.addSubview(v) }
        replyView.isHidden = true
        surface.addSubview(replyView)

        // The confirm prompt, attached above the pill.
        // Both wrap and are never cut: the prompt grows to fit them, or
        // the separate panel is used (ConfirmFit).
        for l in [confirmQuestion, confirmDetail] {
            l.lineBreakMode = .byWordWrapping
            l.maximumNumberOfLines = 0
            l.usesSingleLineMode = false
            l.cell?.wraps = true
            l.cell?.truncatesLastVisibleLine = false
            l.preferredMaxLayoutWidth = ConfirmFit.textWidth
        }
        confirmQuestion.font = .systemFont(ofSize: 12, weight: .semibold)
        confirmDetail.font = .systemFont(ofSize: 10.5)
        confirmDetail.textColor = .secondaryLabelColor
        for v in [ring, confirmQuestion, confirmDetail, yesButton, noButton] as [NSView] {
            confirmContent.addSubview(v)
        }
        let confirmRadius: CGFloat = 16
        if renderMode {
            let solid = SolidCapsule()
            solid.radius = confirmRadius
            confirmContent.frame = solid.bounds
            confirmContent.autoresizingMask = [.width, .height]
            solid.addSubview(confirmContent)
            confirmRow = solid
        } else {
            confirmRow = glassCapsule(content: confirmContent, radius: confirmRadius)
        }
        confirmRow.isHidden = true

        super.init()
        panel.isFloatingPanel = true
        panel.level = .floating
        panel.hidesOnDeactivate = false
        // Key only when asked (a click on the pill or the shortcut).
        panel.becomesKeyOnlyIfNeeded = true
        panel.isMovableByWindowBackground = false
        panel.ignoresMouseEvents = false
        panel.acceptsMouseMovedEvents = true
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        panel.delegate = self

        field.delegate = self
        restartButton.target = self
        restartButton.action = #selector(restartPressed)
        surface.onClick = { [weak self] p in self?.clicked(at: p) }
        surface.onMenu = { [weak self] e, v in self?.showMenu(e, in: v) }
        for s in [surface, confirmContent] as [DragSurfaceBase] {
            s.onDragEnd = { [weak self] in self?.dragEnded() }
            s.onDragging = { [weak self] on in
                self?.dragging = on
                self?.refreshHover()
            }
        }
        // The same path as Hide pill in its menu.
        closeDot.onPress = { [weak self] in self?.onHide() }
        confirmContent.onAnswer = { [weak self] yes in self?.answerConfirm(yes) }
        replyClose.onPress = { [weak self] in self?.dismissReply(.close) }
        replyLabel.onEscape = { [weak self] in self?.dismissReply(.escape) }
        replyLabel.delegate = self
        replyMore.target = self
        replyMore.action = #selector(replyMorePressed)
        yesButton.onPress = { [weak self] in self?.answerConfirm(true) }
        noButton.onPress = { [weak self] in self?.answerConfirm(false) }

        root.frame = NSRect(origin: .zero, size: panel.frame.size)
        root.wantsLayer = true
        root.addSubview(glow)
        root.addSubview(confirmRow)
        root.addSubview(pill)
        root.addSubview(shimmer)
        root.addSubview(dryOutline)
        root.addSubview(closeDot)
        for v in [confirmRow, check] as [NSView] { v.wantsLayer = true }
        closeDot.set(shown: false, animated: false)
        root.layoutPill = { [weak self] in self?.layoutViews() }
        root.onPointer = { [weak self] in self?.refreshHover() }
        panel.contentView = root
        layoutViews()
        refreshTooltip()

        NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in self?.place(animated: false) }
        // Show Reflex's face, switched in Settings.
        NotificationCenter.default.addObserver(forName: UserDefaults.didChangeNotification, object: nil,
                                               queue: .main) { [weak self] _ in
            guard let self, self.faceShown != !self.buddy.isHidden else { return }
            self.place(animated: false)
        }
        // Reflex itself rarely becomes active (the panel never activates
        // it), but when it does change, decide the x again.
        for name in [NSApplication.didResignActiveNotification, NSApplication.didBecomeActiveNotification] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                self?.refreshHover()
            }
        }
        if !renderMode { watchYarnAnchor() }
    }

    // MARK: Inputs

    /// The global shortcut: focuses the pill (expanding it), or gives the
    /// keyboard back when the field already has it.
    func toggle() { apply(model.toggle(current: field.stringValue)) }

    /// The menu item, or Edit last transcript (with the transcript).
    func show(prefill: String = "", purpose: CommandPurpose = .request) {
        apply(model.open(prefill: prefill, purpose: purpose))
    }

    /// Show request pill on or off. Coming back it scales in from the
    /// cursor; going away it scales out (after the keyboard is given back).
    /// Hiding drops the request's line; `then` (the one-time hint) is shown
    /// instead, in the same pill, which leaves once it hid.
    func setPinned(_ on: Bool, then line: DisplayLine? = nil) {
        if !on {
            dropLine()
            if let line { showLine(line) }
        }
        appearPending = on && !panel.isVisible
        hidePending = !on
        apply(model.setPinned(on))
        appearPending = false
        hidePending = false
    }
    var pinned: Bool { model.pinned }

    /// The engine said hello (true) or exited (false).
    func setEngineUp(_ up: Bool) { apply(model.engine(up: up)) }

    /// The microphone muted: the face shows it.
    func setMuted(_ on: Bool) {
        micMuted = on
        buddy.muted = on
        buddy.handsFree = handsFreeListening && !on
    }

    /// Hands-free listening on now (the engine's `listening`): the face
    /// shows it.
    func setHandsFreeListening(_ on: Bool) {
        handsFreeListening = on
        buddy.handsFree = on && !micMuted
    }
    private var micMuted = false
    private var handsFreeListening = false

    /// The mode. Real input shows nothing; dry run a dashed outline and
    /// "dry run" in the placeholder. Switched in Settings and the menu.
    func setMode(_ mode: Mode) {
        self.mode = mode
        let dry = mode == .dryRun
        let base: [NSAttributedString.Key: Any] = [
            .foregroundColor: NSColor.placeholderTextColor, .font: NSFont.systemFont(ofSize: 12.5)]
        let p = NSMutableAttributedString(string: "Ask Reflex", attributes: base)
        if dry {
            p.append(NSAttributedString(string: "  ·  dry run", attributes: [
                .foregroundColor: NSColor.tertiaryLabelColor, .font: NSFont.systemFont(ofSize: 11)]))
        }
        field.placeholderAttributedString = p
        dryOutline.isHidden = !dry
        refreshTooltip()
        layoutViews()
    }

    /// Motion is reduced: the system's Reduce Motion or Settings.
    private var reduced: Bool {
        MotionPrefs(defaults: .standard)
            .reduced(systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
    }

    /// A line about a request, shown in the pill itself (a hidden pill
    /// comes back for it: PillPresence.transient). `line.hideAfter` says
    /// when it hides (nil: it stays, only while a request is busy); a
    /// progress line shows a spinner. The user's words (`line.said`) show
    /// dimmer and quoted, then an arrow and Reflex's part; the words are cut
    /// first when the line is too long (TwoPartLine). The text is set at
    /// once; only then does anything move.
    func showLine(_ line: DisplayLine) {
        resultGeneration += 1
        let mine = resultGeneration
        let wasLine = face == .line && resultShown
        currentLine = line
        // A new line takes over at once: full strength, no cue left over.
        resultLabel.layer?.removeAllAnimations()
        resultLabel.alphaValue = 1
        lineStyle = line.style
        let colour: NSColor
        switch line.style {
        case .subtle: colour = .secondaryLabelColor
        case .failure: colour = NSColor.systemRed.blended(withFraction: 0.15, of: .labelColor) ?? .systemRed
        default: colour = .labelColor
        }
        let shown = TwoPartLine.parts(line)
        let actionText = NSMutableAttributedString(string: shown.action, attributes: [.foregroundColor: colour])
        if line.action != nil {
            // Says the line can be clicked (it opens Settings).
            actionText.append(NSAttributedString(string: "   "))
            actionText.append(NSAttributedString(string: "Open Settings ›", attributes: [
                .foregroundColor: NSColor.controlAccentColor, .underlineStyle: NSUnderlineStyle.single.rawValue]))
        }
        // The widest the label gets: the pill at its widest.
        let room = PillGeometry.maxLineWidth - 2 * PillGeometry.lineInset - PillGeometry.lineGlyph
            - (engineDown ? restartButton.frame.width + 6 : 0)
        let small: NSAttributedString
        if let said = shown.said {
            let kept = TwoPartLine.heardKept(count: said.count) { n in
                TypePanel.lineText(TypePanel.twoPart(said.prefix(n), action: actionText)).size().width <= room
            }
            small = TypePanel.lineText(kept > 0 ? TypePanel.twoPart(said.prefix(kept), action: actionText) : actionText)
        } else {
            small = TypePanel.lineText(actionText)
        }
        // The text is set now, in full; only the new words' alpha moves.
        resultLabel.attributedStringValue = small
        resultLabel.toolTip = line.action.map { line.plain + "\n" + $0.hint } ?? line.plain
        let words = line.style == .listening ? line.said?.text : nil
        if let words, words != lastPartial { wordsAt = CACurrentMediaTime() }
        resultShown = !line.text.isEmpty || shown.said != nil
        if !resultShown { refreshLineText() }
        if resultShown {
            // The width is held only while words are still arriving or the
            // engine works, so the pill does not jitter. A result fits its
            // own text: an earlier, longer line never leaves it stretched.
            if line.style != .listening && line.style != .progress { widthHold.reset() }
            lineFloor = widthHold.width(naturalLineWidth, now: renderMode ? 0 : CACurrentMediaTime())
        }
        flowIn(words, small)
        setSpinner(line.style == .progress, listening: line.style == .listening)
        if line.style != .success { check.isHidden = true }
        place(animated: wasLine)
        if resultShown && !wasLine && face == .line { fadeIn(lineView) }
        syncPresence()
        switch line.style {
        case .success: settle(success: true)
        case .failure: settle(success: false)
        default: break
        }
        guard let wait = line.hideAfter else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + wait) { [weak self] in
            guard let self, self.resultGeneration == mine else { return }
            self.dropLine()
            self.place(animated: true)
            self.syncPresence()
            self.onLineHidden(line)
        }
    }

    /// Forgets the line shown (no timer of it fires any more).
    private func dropLine() {
        resultGeneration += 1
        resultShown = false
        currentLine = nil
        lastPartial = nil
        // The run's width is remembered (WidthHold), not kept on an idle pill.
        lineFloor = 0
        flowTimer?.invalidate()
        flowTimer = nil
        setSpinner(false)
        check.isHidden = true
        refreshLineText()
    }

    /// With no request line: the engine-down text, or nothing.
    private func refreshLineText() {
        guard !resultShown else { return }
        resultLabel.toolTip = nil
        resultLabel.attributedStringValue = engineDown
            ? TypePanel.lineText(NSAttributedString(string: "The engine is not running. Nothing is sent.",
                                                    attributes: [.foregroundColor: NSColor.systemRed]))
            : NSAttributedString(string: "")
    }

    /// New words of a live transcript fade up from faint (WordFlow); the
    /// words already shown stay as they are. `words` is the live
    /// transcript (nil for any other line); it sits after the open quote.
    private func flowIn(_ words: String?, _ full: NSAttributedString) {
        flowTimer?.invalidate()
        flowTimer = nil
        defer { lastPartial = words }
        guard let words, !renderMode, !reduced,
              let start = WordFlow.newTextStart(previous: lastPartial ?? "", current: words),
              start < full.length else { return }
        let open = (TwoPartLine.quoted("") as NSString).length / 2
        let range = NSRange(location: open + start, length: (words as NSString).length - start)
        guard NSMaxRange(range) <= full.length else { return }
        let began = CACurrentMediaTime()
        let paint = { [weak self] in
            guard let self else { return }
            let t = CACurrentMediaTime() - began
            let s = NSMutableAttributedString(attributedString: full)
            s.addAttribute(.foregroundColor, value: TypePanel.heardColour.withAlphaComponent(WordFlow.alpha(at: t)),
                           range: range)
            self.resultLabel.attributedStringValue = s
            if t >= WordFlow.duration {
                self.flowTimer?.invalidate()
                self.flowTimer = nil
                self.resultLabel.attributedStringValue = full
            }
        }
        paint()
        flowTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { _ in paint() }
    }

    /// The dots for a progress line and the shimmer over the pill; the
    /// pulsing microphone and the breathing glow while the talk key is held.
    private func setSpinner(_ on: Bool, listening: Bool = false) {
        spinner.isHidden = !on
        mic.isHidden = !listening
        mic.alpha = 1
        spinnerTimer?.invalidate()
        spinnerTimer = nil
        if on || listening {
            check.isHidden = true
            settleTimer?.invalidate()
            settleTimer = nil
        }
        let reduce = reduced
        if listening { glow.color = NSColor(calibratedRed: 1.0, green: 0.36, blue: 0.48, alpha: 1) }
        glow.strength = listening ? (renderMode ? 0.9 : Motion.glow(at: 0, reduced: reduce)) : (settleTimer == nil ? 0 : glow.strength)
        shimmer.phase = on && !reduce ? (renderMode ? 0.55 : Motion.shimmer(at: 0)) : nil
        guard on || listening, !renderMode else { return }
        let began = CACurrentMediaTime()
        var lastStep = 0
        spinnerTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 30, repeats: true) { [weak self] _ in
            guard let self else { return }
            let t = CACurrentMediaTime() - began
            if listening {
                self.mic.alpha = 0.55 + 0.45 * CGFloat((cos(t * 2 * .pi / 1.2) + 1) / 2)
                self.glow.strength = Motion.glow(at: t, reduced: reduce)
            } else {
                let step = Int(t / 0.28)
                if step != lastStep {
                    lastStep = step
                    self.spinner.phase += 1
                }
                if !reduce { self.shimmer.phase = Motion.shimmer(at: t) }
            }
        }
    }

    /// The end of a request. Success is a brief soft green cue (SuccessCue;
    /// a steady colour under reduced motion), then the action dims and the
    /// pill is ready again: no check, no "finished" look. Failure is a short
    /// red glow; nothing shakes, so commands read as one flow. Visual only;
    /// the line is already shown.
    private func settle(success: Bool) {
        check.isHidden = true
        glow.color = success ? .systemGreen : .systemRed
        settleTimer?.invalidate()
        settleTimer = nil
        if renderMode {
            glow.strength = success ? (renderSettled ? 0 : SuccessCue.peak) : 0.8
            if success && renderSettled { resultLabel.alphaValue = SuccessCue.settledAlpha }
            return
        }
        let reduce = reduced
        let began = CACurrentMediaTime()
        let strength = { (t: Double) -> CGFloat in
            success ? SuccessCue.glow(at: t, reduced: reduce) : Motion.settle(at: t)
        }
        let length = success ? SuccessCue.cue : Motion.settleGlow
        glow.strength = strength(0)
        settleTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { [weak self] timer in
            guard let self else { return timer.invalidate() }
            let t = CACurrentMediaTime() - began
            self.glow.strength = strength(t)
            if t >= length {
                timer.invalidate()
                self.settleTimer = nil
                self.glow.strength = 0
            }
        }
        guard success else { return }
        // After the cue the action stays readable, dimmed, until it hides.
        let mine = resultGeneration
        DispatchQueue.main.asyncAfter(deadline: .now() + SuccessCue.cue) { [weak self] in
            guard let self, self.resultGeneration == mine else { return }
            NSAnimationContext.runAnimationGroup { ctx in
                ctx.duration = reduce ? 0 : Motion.fadeIn
                self.resultLabel.animator().alphaValue = SuccessCue.settledAlpha
            }
        }
    }

    // MARK: Motion helpers (layer animations only: the views' own state is
    // already final, so nothing waits on them)

    /// Scales `view` in about `origin` (its own coordinates; its centre when
    /// nil) with the appear spring, fading in.
    private func springIn(_ view: NSView, origin: CGPoint? = nil, from scale: CGFloat = Motion.appearScale) {
        guard !renderMode, let layer = view.layer else { return }
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0
        fade.toValue = 1
        fade.duration = Motion.fadeIn
        layer.add(fade, forKey: "reflex.fade")
        if reduced { return }
        let o = origin ?? CGPoint(x: view.bounds.midX, y: view.bounds.midY)
        let spring = CASpringAnimation(keyPath: "transform")
        spring.mass = Motion.appear.mass
        spring.stiffness = Motion.appear.stiffness
        spring.damping = Motion.appear.damping
        spring.fromValue = TypePanel.scale(scale, about: o, in: layer)
        spring.toValue = CATransform3DIdentity
        spring.duration = Motion.duration(Motion.appear)
        layer.add(spring, forKey: "reflex.spring")
    }

    /// A scale of `s` about point `p` of a layer (whatever its anchor).
    private static func scale(_ s: CGFloat, about p: CGPoint, in layer: CALayer) -> CATransform3D {
        let a = CGPoint(x: layer.anchorPoint.x * layer.bounds.width, y: layer.anchorPoint.y * layer.bounds.height)
        var t = CATransform3DMakeTranslation(p.x - a.x, p.y - a.y, 0)
        t = CATransform3DScale(t, s, s, 1)
        return CATransform3DTranslate(t, a.x - p.x, a.y - p.y, 0)
    }

    /// The pill (or pop-up) appears: it scales in from the cursor, or
    /// from `origin` (root coordinates; the pill's centre when it comes
    /// back for a request, wherever the pointer is).
    private func appear(origin: CGPoint? = nil) {
        visibilityGeneration += 1
        leaving = false
        panel.alphaValue = 1
        root.layer?.removeAnimation(forKey: "reflex.out")
        root.layer?.removeAnimation(forKey: "reflex.outFade")
        springIn(root, origin: origin ?? Motion.scaleOrigin(cursor: NSEvent.mouseLocation, frame: panel.frame))
        refreshHover()
        refreshBuddy()
    }

    /// The fade only, for the line's views as the pill widens for them.
    private func fadeIn(_ view: NSView) {
        guard !renderMode, let layer = view.layer else { return }
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0
        fade.toValue = 1
        fade.duration = Motion.fadeIn
        layer.add(fade, forKey: "reflex.fade")
    }

    /// The pill's centre, in the root's coordinates.
    private var pillCentre: CGPoint { CGPoint(x: pill.frame.midX, y: pill.frame.midY) }

    /// Hides the panel: keyboard back first (by the caller), then it
    /// scales and fades out and is ordered out. A show in the meantime
    /// cancels the order-out.
    private func disappear(origin about: CGPoint? = nil) {
        visibilityGeneration += 1
        let mine = visibilityGeneration
        leaving = true
        closeDot.set(shown: false, animated: false)
        refreshHover()
        guard panel.isVisible, !renderMode, !reduced, let layer = root.layer else {
            panel.orderOut(nil)
            return
        }
        let origin = about ?? Motion.scaleOrigin(cursor: NSEvent.mouseLocation, frame: panel.frame)
        let shrink = CABasicAnimation(keyPath: "transform")
        shrink.toValue = TypePanel.scale(0.92, about: origin, in: layer)
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.toValue = 0
        for a in [shrink, fade] {
            a.duration = Motion.fadeOut
            a.timingFunction = CAMediaTimingFunction(name: .easeIn)
            a.fillMode = .forwards
            a.isRemovedOnCompletion = false
        }
        CATransaction.begin()
        CATransaction.setCompletionBlock { [weak self] in
            guard let self, self.visibilityGeneration == mine else { return }
            self.panel.orderOut(nil)
            layer.removeAnimation(forKey: "reflex.out")
            layer.removeAnimation(forKey: "reflex.outFade")
        }
        layer.add(shrink, forKey: "reflex.out")
        layer.add(fade, forKey: "reflex.outFade")
        CATransaction.commit()
    }

    // MARK: Reply (an answer from Reflex)

    /// One line of a reply's text.
    static let replyLineHeight: CGFloat = NSLayoutManager().defaultLineHeight(for: replyFont)

    var replyShown: Bool { replyCard.isShown }

    /// Shows an answer in the grown pill (a hidden pill comes back for it):
    /// the face telling, the text wrapped to at most three lines, an x. It
    /// stays 12 s (longer while the pointer is on it or it is read aloud),
    /// or until its x, Esc or the next request.
    func showReply(_ r: Reply) {
        let wasReply = face == .reply
        replyCard.show(r, now: now)
        replyLabel.stringValue = r.text
        replyLabel.toolTip = nil
        replyLayout = fitReply(r.text)
        replyClose.set(shown: true, animated: false)
        place(animated: wasReply || panel.isVisible)
        if !wasReply && face == .reply { fadeIn(replyView) }
        syncPresence()
        refreshBuddy()
        scheduleReplyTick()
        watchEscape(true)
    }

    /// The reply leaves the pill (nothing happens when none is shown).
    func dismissReply(_ why: ReplyDismissal) {
        guard let r = replyCard.dismiss(why) else { return }
        replyTimer?.invalidate()
        replyTimer = nil
        watchEscape(false)
        if panel.firstResponder === replyLabel.currentEditor() || panel.firstResponder === replyLabel {
            panel.makeFirstResponder(nil)
        }
        replyLayout = nil
        place(animated: true)
        syncPresence()
        refreshBuddy()
        onReplyDismissed(r, why)
    }

    /// The reply is being read aloud (it does not time out meanwhile).
    func setReplySpeaking(_ on: Bool) {
        replyCard.speaking(on, now: now)
        scheduleReplyTick()
    }

    @objc private func replyMorePressed() {
        guard let r = replyCard.reply else { return }
        onReplyMore(r)
    }

    /// The grown pill's size for this text, measured in the reply's font.
    private func fitReply(_ text: String) -> ReplyFit.Layout {
        let attrs: [NSAttributedString.Key: Any] = [.font: TypePanel.replyFont]
        let s = NSAttributedString(string: text, attributes: attrs)
        let single = s.size().width
        return ReplyFit.layout(singleLine: single, lineHeight: TypePanel.replyLineHeight, face: faceShown) { w in
            s.boundingRect(with: NSSize(width: w, height: .greatestFiniteMagnitude),
                           options: [.usesLineFragmentOrigin, .usesFontLeading]).height
        }
    }

    /// One timer at the reply's deadline; none while it cannot time out.
    private func scheduleReplyTick() {
        replyTimer?.invalidate()
        replyTimer = nil
        guard !renderMode, let at = replyCard.nextCheck else { return }
        replyTimer = Timer.scheduledTimer(withTimeInterval: max(at - now, 0) + 0.02, repeats: false) { [weak self] _ in
            guard let self else { return }
            self.replyTimer = nil
            if let r = self.replyCard.reply, self.replyCard.tick(now: self.now) {
                self.finishTimedOut(r)
            } else {
                self.scheduleReplyTick()
            }
        }
    }

    private func finishTimedOut(_ r: Reply) {
        replyTimer = nil
        watchEscape(false)
        if panel.firstResponder === replyLabel.currentEditor() { panel.makeFirstResponder(nil) }
        replyLayout = nil
        place(animated: true)
        syncPresence()
        refreshBuddy()
        onReplyDismissed(r, .timeout)
    }

    /// Esc dismisses a reply while it is shown, wherever the keyboard is
    /// (the pill does not take the keyboard to show it). Only Esc is
    /// looked at, and only while a reply is up.
    private func watchEscape(_ on: Bool) {
        for m in escMonitors { NSEvent.removeMonitor(m) }
        escMonitors = []
        guard on, !renderMode else { return }
        let esc: UInt16 = 53
        if let g = NSEvent.addGlobalMonitorForEvents(matching: .keyDown, handler: { [weak self] e in
            guard e.keyCode == esc else { return }
            DispatchQueue.main.async { self?.dismissReply(.escape) }
        }) { escMonitors.append(g) }
        if let l = NSEvent.addLocalMonitorForEvents(matching: .keyDown, handler: { [weak self] e in
            guard let self, e.keyCode == esc, self.face == .reply, e.window === self.panel else { return e }
            self.dismissReply(.escape)
            return nil
        }) { escMonitors.append(l) }
    }

    // MARK: Confirm prompt (attached)

    private var now: Double { Date().timeIntervalSinceReferenceDate }

    /// The engine's confirm prompt, attached above the pill. False when
    /// the whole question and every reason do not fit above the pill: then
    /// nothing is shown here and the caller uses the separate panel.
    @discardableResult
    func showConfirm(id: UInt64, question: String, reasons: [String], countdownMs: UInt64) -> Bool {
        let detail = ConfirmPrompt.detail(reasons)
        guard fitConfirm(question: question, detail: detail) else { return false }
        applyConfirm(confirmModel.open(id: id, question: question, reasons: reasons,
                                       countdownMs: countdownMs, now: now))
        return true
    }

    /// The full wrapped height of a text in the prompt's labels.
    private func measure(_ text: String, bold: Bool, width: CGFloat) -> CGFloat {
        let l = bold ? confirmQuestion : confirmDetail
        let saved = l.stringValue
        l.stringValue = text
        defer { l.stringValue = saved }
        guard let cell = l.cell else { return .greatestFiniteMagnitude }
        return cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: .greatestFiniteMagnitude)).height
    }

    /// Sizes the attached prompt to its text. False: it does not fit.
    private func fitConfirm(question: String, detail: String) -> Bool {
        let shown = detail.isEmpty ? TypePanel.confirmHint : detail
        switch ConfirmFit.place(question: question, detail: shown,
                                measure: { [unowned self] t, b, w in self.measure(t, bold: b, width: w) }) {
        case .panel: return false
        case .attached(let size, let q, let d):
            confirmLayout = (size, q, d)
            return true
        }
    }

    /// After layout: is every word on screen? Only then can yes be accepted.
    private func confirmFullyShown() -> Bool {
        let w = confirmQuestion.frame.width
        let cut = !ConfirmFit.nothingCut(
            question: (confirmQuestion.frame.height, measure(confirmQuestion.stringValue, bold: true, width: w)),
            detail: (confirmDetail.frame.height, measure(confirmDetail.stringValue, bold: false, width: w)))
        let rowOnScreen = panel.convertToScreen(confirmRow.convert(confirmRow.bounds, to: nil))
        let onScreen = NSScreen.screens.contains { $0.frame.contains(rowOnScreen) }
        return !cut && onScreen && !confirmRow.isHidden
    }

    /// The engine closed a prompt.
    func closeConfirm(id: UInt64) { applyConfirm(confirmModel.closed(id: id)) }

    /// The engine went away.
    func resetConfirm() { applyConfirm(confirmModel.reset()) }

    var confirmOpen: Bool { confirmModel.isOpen }

    private func answerConfirm(_ yes: Bool) { applyConfirm(confirmModel.answer(yes, now: now)) }

    private func applyConfirm(_ effects: [ConfirmEffect]) {
        batch.begin()
        defer { if batch.end() { syncPresence() } }
        for e in effects {
            switch e {
            case .show(let id, let question, let detail):
                confirmQuestion.stringValue = question
                confirmQuestion.toolTip = question
                confirmDetail.stringValue = detail.isEmpty ? TypePanel.confirmHint : detail
                confirmDetail.toolTip = nil
                let wasHidden = confirmRow.isHidden
                confirmRow.isHidden = false
                place(animated: false)
                if wasHidden { springIn(confirmRow) }
                // Key while open, so Return and Esc answer without a click.
                panel.makeKeyAndOrderFront(nil)
                // Yes only once every word is on screen.
                let fully = confirmFullyShown()
                confirmModel.shown(fully: fully)
                onConfirmShown(id, fully)
                panel.makeFirstResponder(confirmContent)
                confirmTimer?.invalidate()
                // A frame-rate tick, so the ring depletes smoothly.
                confirmTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { [weak self] _ in
                    guard let self else { return }
                    self.ring.fraction = CGFloat(self.confirmModel.remaining(now: self.now))
                    self.applyConfirm(self.confirmModel.tick(now: self.now))
                }
            case .hide:
                confirmTimer?.invalidate()
                confirmTimer = nil
                confirmRow.isHidden = true
                if panel.firstResponder === confirmContent { panel.makeFirstResponder(nil) }
            case .resignKey:
                // Ordering out gives the keyboard back to the app in front.
                panel.orderOut(nil)
                if panel.isKeyWindow { panel.resignKey() }
            case .send(let m):
                // A No always goes out; a Yes only from a closed prompt.
                guard SendRule.mayDeliver(m, panelVisible: panel.isVisible, panelKey: panel.isKeyWindow) else {
                    NSSound.beep()
                    continue
                }
                onConfirmSend(m)
            case .showPill:
                place(animated: false)
                if presence != .hidden { panel.orderFrontRegardless() }
            }
        }
    }

    /// Read back by the self-check; nothing else depends on these.
    var isVisible: Bool { panel.isVisible }
    var isKey: Bool { panel.isKeyWindow }
    var fieldHasFocus: Bool {
        guard let editor = panel.firstResponder as? NSTextView else { return false }
        return editor.delegate as? NSTextField === field
    }
    var fieldText: String { field.stringValue }
    var engineDownShown: Bool { engineDown && panel.isVisible && !restartButton.isHidden }
    var frame: NSRect { panel.frame }

    /// The self-check types without a keyboard; the user never reaches this.
    func setTextForSelfCheck(_ text: String) { field.stringValue = text }
    func submitForSelfCheck() { apply(model.submit(field.stringValue)) }
    func upForSelfCheck() { apply(model.up(current: field.stringValue)) }

    @objc private func restartPressed() { onRestart() }

    private func clicked(at p: NSPoint) {
        // A reply is read or selected, not a field to open.
        if face == .reply { return }
        if face == .line, resultShown, let action = currentLine?.action {
            onLineAction(action)
            return
        }
        // A pill that came back only for a request is not a field.
        guard model.pinned else { return }
        // No badge any more: a click expands a collapsed pill.
        switch PillClick.at(p, badge: .null, expanded: expanded) {
        case .expand: if !model.isOpen { toggle() }
        case .toggleMode, .none: break
        }
    }

    private func dragEnded() {
        defer { refreshHover() }
        guard presence.atAnchor else { return }
        let clamped = PillGeometry.clamp(panel.frame, to: NSScreen.screens.map(\.visibleFrame))
        let anchor = PillGeometry.anchor(ofPanel: clamped)
        UserDefaults.standard.set(NSStringFromPoint(anchor), forKey: TypePanel.anchorKey)
        place(animated: false)
    }

    private func showMenu(_ event: NSEvent, in view: NSView) {
        let menu = NSMenu()
        for (title, sel) in [("Hide pill", #selector(menuHide)), ("Reset position", #selector(menuReset)),
                             ("Permissions…", #selector(menuPermissions)), ("Settings…", #selector(menuSettings))] {
            let i = NSMenuItem(title: title, action: sel, keyEquivalent: "")
            i.target = self
            menu.addItem(i)
        }
        NSMenu.popUpContextMenu(menu, with: event, for: view)
    }

    @objc private func menuHide() { onHide() }
    @objc private func menuPermissions() { onPermissions() }
    @objc private func menuSettings() { onSettings() }
    @objc private func menuReset() {
        UserDefaults.standard.removeObject(forKey: TypePanel.anchorKey)
        place(animated: false)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool {
        if control === replyLabel {
            guard sel == #selector(NSResponder.cancelOperation(_:)) else { return false }
            dismissReply(.escape)
            return true
        }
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

    /// The pill became key on its own: it takes typing now.
    func windowDidBecomeKey(_ notification: Notification) {
        // Key for the confirm prompt's Return and Esc: the field is not
        // being opened.
        if confirmModel.isOpen { return }
        // Key for selecting a reply's text: the field is not being opened.
        if face == .reply { return }
        let wasOpen = model.isOpen
        apply(model.focused())
        if !wasOpen && model.isOpen { place(animated: true) }
    }

    /// A click in another app took key status: the pop-up closes, the pill
    /// keeps its text, stops taking typing and collapses.
    func windowDidResignKey(_ notification: Notification) {
        let wasOpen = model.isOpen
        apply(model.blurred())
        if wasOpen && !model.isOpen && model.pinned { place(animated: true) }
    }

    // MARK: Effects

    private func apply(_ effects: [CommandEffect]) {
        batch.begin()
        defer { if batch.end() { syncPresence() } }
        for effect in effects {
            switch effect {
            case .open(let prefill, _):
                field.stringValue = prefill
                let comingIn = !panel.isVisible
                place(animated: panel.isVisible)
                // Key, so the field gets the typing; Reflex is not activated.
                panel.makeKeyAndOrderFront(nil)
                if comingIn { appear() }
                refreshBuddy()
                panel.makeFirstResponder(field)
                field.currentEditor()?.selectedRange = NSRange(location: (prefill as NSString).length, length: 0)
            case .setText(let text):
                field.stringValue = text
                field.currentEditor()?.selectedRange = NSRange(location: (text as NSString).length, length: 0)
            case .showEngineDown:
                engineDown = true
                refreshLineText()
                place(animated: false)
            case .hideEngineDown:
                engineDown = false
                refreshLineText()
                place(animated: false)
            case .close:
                // End editing first so no field editor is left to take keys,
                // then clear the text and order the panel out. Ordering out
                // gives the keyboard back to the app in front.
                panel.makeFirstResponder(nil)
                field.stringValue = ""
                closeDot.set(shown: false, animated: false)
                if hidePending && presence == .transient {
                    // Hiding the pill with the hint to show: the same pill
                    // stays, compact, until the hint hid.
                    shownPresence = .transient
                    place(animated: true)
                } else if hidePending {
                    // Hiding the pill: no send follows, so it may fade out.
                    disappear()
                } else {
                    visibilityGeneration += 1
                    panel.orderOut(nil)
                }
            case .resignKey:
                // orderOut already resigns key; this makes it explicit and
                // certain before anything is sent.
                if panel.isKeyWindow { panel.resignKey() }
            case .send(let message):
                guard SendRule.mayDeliver(message, panelVisible: panel.isVisible, panelKey: panel.isKeyWindow) else {
                    // Cannot happen after close and resignKey; if it ever
                    // does, sending nothing is the safe side.
                    NSSound.beep()
                    continue
                }
                send(message)
                // A new request: the answer to the last one goes.
                if case .typed = message { dismissReply(.nextRequest) }
            case .showPill:
                place(animated: false)
                // Front, never key: the pill does not take focus by existing.
                panel.orderFrontRegardless()
                if appearPending { appear() } else { visibilityGeneration += 1; leaving = false }
                refreshBuddy()
            }
        }
    }

    // MARK: Presence and the close button

    /// Where the pill is now (PillPresence).
    private var presence: PillPresence {
        PillPresence.of(pinned: model.pinned, popUpOpen: model.isOpen && !model.pinned,
                        hasLine: resultShown || replyCard.isShown, confirmOpen: confirmModel.isOpen || confirmShown)
    }

    /// A hidden pill comes back, compact, at its spot while a request has
    /// something to show, and leaves when nothing is left. The pinned pill
    /// and the pop-up are shown and hidden by their own effects.
    private func syncPresence() {
        // Never in the middle of an effect list: nothing may order the
        // panel front between resignKey and send. It runs once after.
        guard !renderMode, batch.requestSync() else { return }
        let now = presence
        let was = shownPresence
        shownPresence = now
        switch now {
        case .transient where was == .hidden || was == .popUp || !panel.isVisible || leaving:
            place(animated: false)
            panel.orderFrontRegardless()
            appear(origin: pillCentre)
        case .hidden where was == .transient && panel.isVisible:
            disappear(origin: pillCentre)
        default:
            break
        }
        refreshHover()
    }

    /// Shows the x exactly while the pointer is over the pill or the x
    /// (HoverClose), from the real pointer location. Called on every
    /// pointer event, every tracking-area rebuild and layout (the pill
    /// resized), drag start and end, appear and hide, and app activation
    /// changes; while it is shown, also a few times a second, so even an
    /// event the system never sends cannot leave it on.
    private func refreshHover() {
        guard !renderMode else { return }
        if replyCard.isShown {
            // The pointer on the reply holds it (reading, selecting).
            let p = root.convert(panel.convertPoint(fromScreen: NSEvent.mouseLocation), from: nil)
            let on = panel.isVisible && face == .reply && pill.frame.contains(p)
            if on != replyCard.hovering {
                replyCard.hover(on, now: now)
                scheduleReplyTick()
            }
        }
        let available = model.pinned && panel.isVisible && !leaving
        let pointer = root.convert(panel.convertPoint(fromScreen: NSEvent.mouseLocation), from: nil)
        let on = HoverClose.visible(pointer: pointer, pill: pill.frame, button: closeDot.frame,
                                    dragging: dragging, available: available)
        if on != closeDot.shown { closeDot.set(shown: on, animated: !reduced) }
        if on, hoverTimer == nil {
            hoverTimer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
                self?.refreshHover()
            }
        } else if !on {
            hoverTimer?.invalidate()
            hoverTimer = nil
        }
    }

    private func refreshTooltip() {
        field.toolTip = "Return runs it · Esc closes · ↑↓ recent · \(shortcut) focuses"
        surface.toolTip = mode == .dryRun
            ? "Dry run: nothing is sent. Switch to Real in Settings or the menu." : nil
    }

    // MARK: Layout

    /// The field is expanded: open for typing, or the pop-up.
    private var expanded: Bool { renderExpanded ?? model.isOpen }
    private var confirmShown: Bool { !confirmRow.isHidden }
    /// What the pill shows now.
    private var face: PillFace {
        PillFace.of(editing: expanded, hasReply: replyCard.isShown && replyLayout != nil, hasLine: resultShown,
                    engineDown: engineDown)
    }
    /// The pill's height: taller only for a reply of more than one line.
    private var pillHeight: CGFloat {
        face == .reply ? (replyLayout?.size.height ?? PillGeometry.collapsed.height) : PillGeometry.collapsed.height
    }
    private var lineGlyphShown: Bool { !(spinner.isHidden && mic.isHidden && check.isHidden) }

    /// The pill's width: the field's, or as wide as its line needs.
    private var pillWidth: CGFloat {
        if face == .reply, let replyLayout { return replyLayout.size.width }
        guard face == .line else { return PillGeometry.pillSize(expanded: expanded, face: faceShown).width }
        return max(naturalLineWidth, lineFloor)
    }

    /// The width the line alone needs.
    private var naturalLineWidth: CGFloat {
        PillGeometry.lineWidth(forText: resultLabel.attributedStringValue.size().width,
                               glyph: lineGlyphShown || faceShown,
                               trailing: engineDown ? restartButton.frame.width + 6 : 0, face: faceShown)
    }

    /// What sits above the pill: the confirm prompt, or nothing.
    private var above: CGSize? { confirmShown ? confirmLayout.size : nil }

    /// Line text in the pill's type, cut with "…" at the end.
    private static func lineText(_ text: NSAttributedString) -> NSAttributedString {
        let s = NSMutableAttributedString(attributedString: text)
        let para = NSMutableParagraphStyle()
        para.lineBreakMode = .byTruncatingTail
        let all = NSRange(location: 0, length: s.length)
        s.addAttribute(.font, value: NSFont.systemFont(ofSize: 12), range: all)
        s.addAttribute(.paragraphStyle, value: para, range: all)
        if text.length > 0, text.attribute(.foregroundColor, at: 0, effectiveRange: nil) == nil {
            s.addAttribute(.foregroundColor, value: NSColor.labelColor, range: all)
        }
        return s
    }

    /// The user's words: dimmer than Reflex's part.
    static let heardColour = NSColor.secondaryLabelColor

    /// The user's words, quoted, in the heard colour; corrected words
    /// underlined in `mark`, so they can be told apart from what was heard
    /// as said.
    static func heard(_ said: Said, mark: NSColor = .systemOrange) -> NSAttributedString {
        let line = NSMutableAttributedString()
        let plain: [NSAttributedString.Key: Any] = [.foregroundColor: heardColour]
        line.append(NSAttributedString(string: TwoPartLine.quoted(""), attributes: plain))
        let close = line.length / 2
        for p in said.parts {
            var attrs = plain
            if p.corrected {
                attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
                attrs[.foregroundColor] = mark
            }
            line.insert(NSAttributedString(string: p.text, attributes: attrs), at: line.length - close)
        }
        return line
    }

    /// “What was said” → what Reflex does (no arrow when Reflex has no part).
    static func twoPart(_ said: Said, action: NSAttributedString) -> NSAttributedString {
        let line = NSMutableAttributedString(attributedString: heard(said))
        guard action.length > 0 else { return line }
        line.append(NSAttributedString(string: TwoPartLine.arrow, attributes: [.foregroundColor: NSColor.tertiaryLabelColor]))
        line.append(action)
        return line
    }

    /// Lays the views out from the root's current size.
    private func layoutViews() {
        let m = PillGeometry.margin
        let b = root.bounds
        let h = PillGeometry.collapsed.height
        let H = pillHeight
        // During an animated resize the pill follows the panel's width;
        // with the prompt above (wider), it keeps its own.
        let pillW = confirmShown ? min(pillWidth, b.width - 2 * m) : b.width - 2 * m
        pill.frame = NSRect(x: ((b.width - pillW) / 2).rounded(), y: m, width: pillW, height: H)
        // The one-line contents keep to the top row of a grown pill.
        let pb = NSRect(x: 0, y: H - h, width: pillW, height: h)
        let lineFace = face == .line
        // The Restart button sits on the right whenever the engine is down.
        restartButton.isHidden = !engineDown
        let rw = restartButton.frame.width
        restartButton.setFrameOrigin(NSPoint(x: pb.width - 8 - rw, y: pb.minY + ((h - restartButton.frame.height) / 2).rounded()))
        let trailing: CGFloat = engineDown ? rw + 6 : 0

        // The field and the return mark (the Restart button in its place).
        let fieldFace = face == .field
        field.isHidden = !fieldFace
        glyph.isHidden = !fieldFace || engineDown
        glyph.frame = NSRect(x: pb.width - 17 - 9, y: pb.minY + (h - 17) / 2, width: 17, height: 17)
        let fieldX: CGFloat = faceShown ? Buddy.textX : 14
        let fieldEnd = engineDown ? restartButton.frame.minX : glyph.frame.minX
        field.frame = NSRect(x: fieldX, y: pb.minY + (h - 17) / 2, width: max(10, fieldEnd - 6 - fieldX), height: 17)
        field.font = .systemFont(ofSize: expanded ? 13 : 12.5)
        field.takesMouse = expanded

        // The line: glyph, then the text, cut with "…" if still too long.
        lineView.isHidden = !lineFace
        lineView.frame = pb
        let inset = PillGeometry.lineInset
        // The face takes the glyphs' place (it shows the same states).
        glyphBox.isHidden = faceShown
        glyphBox.frame = NSRect(origin: .zero, size: pb.size)
        let glyphW: CGFloat = faceShown || lineGlyphShown ? PillGeometry.lineGlyph : 0
        spinner.frame = NSRect(x: inset - 3, y: (h - 10) / 2, width: 18, height: 10)
        mic.frame = NSRect(x: inset - 3, y: (h - 16) / 2, width: 18, height: 16)
        check.frame = NSRect(x: inset - 3, y: (h - 16) / 2, width: 18, height: 16)
        resultLabel.frame = NSRect(x: inset + glyphW, y: (h - 16) / 2,
                                   width: max(10, pb.width - inset - glyphW - inset - trailing + 4), height: 16)

        // The reply: text from the top, the x level with its first line,
        // "More in History" at the bottom right when the text is cut.
        let replyFace = face == .reply
        replyView.isHidden = !replyFace
        replyView.frame = NSRect(x: 0, y: 0, width: pillW, height: H)
        if replyFace, let l = replyLayout {
            // The label's cell insets its text by 2 pt on each side.
            replyLabel.frame = NSRect(x: l.textX - 2, y: H - ReplyFit.topPad - l.textHeight - 1,
                                      width: l.textWidth + 4, height: l.textHeight + 2)
            replyLabel.preferredMaxLayoutWidth = l.textWidth + 4
            let lineMid = H - ReplyFit.topPad - TypePanel.replyLineHeight / 2
            replyClose.frame = NSRect(x: pillW - 8 - 16, y: (lineMid - 8).rounded(), width: 16, height: 16)
            replyMore.isHidden = !l.cut
            let mw = replyMore.frame.width
            replyMore.frame = NSRect(x: pillW - 12 - mw, y: ReplyFit.bottomPad - 3, width: mw, height: 16)
        }

        dryOutline.frame = pill.frame
        shimmer.frame = pill.frame
        glow.frame = b
        glow.capsule = pill.frame

        // The confirm prompt: ring, question, detail, No and Yes.
        let cs = confirmLayout.size
        confirmRow.frame = NSRect(x: ((b.width - cs.width) / 2).rounded(), y: m + H + PillGeometry.aboveGap,
                                  width: cs.width, height: cs.height)
        if let renderRing { ring.fraction = renderRing }
        let bh: CGFloat = 20
        let yesW = yesButton.fittingWidth, noW = noButton.fittingWidth
        let by = ConfirmFit.bottomPad
        yesButton.frame = NSRect(x: cs.width - 12 - yesW, y: by, width: yesW, height: bh)
        noButton.frame = NSRect(x: yesButton.frame.minX - 6 - noW, y: by, width: noW, height: bh)
        // Question at the top, the reasons under it, both wrapped in the
        // full text column; the buttons have their own row.
        let tx = ConfirmFit.textX, tw = ConfirmFit.textWidth
        let qh = confirmLayout.question, dh = confirmLayout.detail
        confirmQuestion.frame = NSRect(x: tx, y: cs.height - ConfirmFit.topPad - qh, width: tw, height: qh)
        confirmDetail.frame = NSRect(x: tx, y: confirmQuestion.frame.minY - ConfirmFit.textGap - dh, width: tw, height: dh)
        ring.frame = NSRect(x: 12, y: cs.height - ConfirmFit.topPad - 20, width: 20, height: 20)
        // The x sits on the pill's top-left corner.
        closeDot.frame = NSRect(x: pill.frame.minX - 5, y: pill.frame.maxY - 11, width: 16, height: 16)
        // The face: a fixed slot at the leading edge, so the text never
        // moves when its expression changes.
        buddy.isHidden = !faceShown
        buddy.dry = mode == .dryRun
        buddy.frame = NSRect(x: Buddy.leading - 4, y: pb.minY, width: Buddy.diameter + 8, height: h)
        refreshBuddy()
        // The pill may have grown or shrunk under a still pointer.
        refreshHover()
    }

    // MARK: Face

    /// Show Reflex's face (Settings; on by default).
    private var faceShown: Bool { renderFace ?? MotionPrefs(defaults: .standard).showFace }

    /// The face's expression for the pill's state now (Buddy).
    private var targetExpression: BuddyExpression {
        if let renderBuddy { return renderBuddy }
        let line = face == .line && resultShown ? currentLine : nil
        return Buddy.expression(
            lineStyle: line?.style,
            words: line.map { $0.style == .listening && $0.said != nil } ?? false,
            question: line.map { Buddy.isQuestion($0.text) } ?? false,
            confirm: confirmModel.isOpen || confirmShown, reply: face == .reply, engineDown: engineDown)
    }

    /// Picks up a new expression (its clock restarts) and runs the face's
    /// clock only while it is shown, on screen and motion is not reduced.
    private func refreshBuddy() {
        guard faceShown else {
            buddyTimer?.invalidate()
            buddyTimer = nil
            return
        }
        let now = CACurrentMediaTime()
        let target = targetExpression
        if target != buddyExpression {
            buddyExpression = target
            buddyStart = now
        }
        let still = renderMode || reduced
        if still || !panel.isVisible {
            buddyTimer?.invalidate()
            buddyTimer = nil
            var pose = Buddy.pose(Buddy.current(buddyExpression, since: still ? 0 : now - buddyStart),
                                  t: 0, reduced: true)
            if renderMode, let renderWatch { pose.look = renderWatch }
            buddy.pose = pose
            return
        }
        tickBuddy()
        guard buddyTimer == nil else { return }
        nextBlink = now + Buddy.blinkInterval(random: Double.random(in: 0..<1))
        buddyTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 30, repeats: true) { [weak self] _ in
            self?.tickBuddy()
        }
    }

    /// One frame of the face: blink, glance, nod, the expression's motion.
    private func tickBuddy() {
        guard panel.isVisible, !reduced else { return refreshBuddy() }
        let now = CACurrentMediaTime()
        if blinkStart == nil, now >= nextBlink { blinkStart = now }
        var blink: CGFloat = 1
        if let b = blinkStart {
            blink = Buddy.blinkOpen(at: now - b)
            if now - b >= Buddy.blinkDuration {
                blinkStart = nil
                nextBlink = now + Buddy.blinkInterval(random: Double.random(in: 0..<1))
            }
        }
        let centre = panel.convertPoint(toScreen: buddy.convert(NSPoint(x: buddy.bounds.midX, y: buddy.bounds.midY),
                                                                to: nil))
        let since = now - buddyStart
        // The yarn ball, while it shows, takes the eyes from the pointer.
        let ball = ballLocation?()
        buddy.pose = Buddy.pose(Buddy.current(buddyExpression, since: since), t: since, reduced: false, blink: blink,
                                glance: Buddy.glance(pointer: NSEvent.mouseLocation, face: centre),
                                sinceWords: wordsAt.map { now - $0 },
                                watch: ball.map { Buddy.watch(ball: $0, face: centre) })
    }

    /// Sizes and places the panel. The pill keeps its anchor (bottom
    /// centre); it grows sideways and the result line grows upward. The
    /// pop-up sits near the top of the active screen instead.
    private func place(animated: Bool) {
        let size = PillGeometry.panelSize(pillWidth: pillWidth, above: above, pillHeight: pillHeight)
        let screens = NSScreen.screens.map(\.visibleFrame)
        var frame: CGRect
        if presence.atAnchor || renderExpanded != nil {
            frame = PillGeometry.panelFrame(anchor: anchor(), pillWidth: pillWidth, above: above, pillHeight: pillHeight)
            frame = PillGeometry.clamp(frame, to: screens)
        } else {
            let mouse = NSEvent.mouseLocation
            let screen = NSScreen.main
                ?? NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) })
                ?? NSScreen.screens.first
            guard let visible = screen?.visibleFrame else { return }
            frame = commandPanelFrame(visible: visible, size: size)
        }
        if animated && !reduced && panel.isVisible && !renderMode {
            NSAnimationContext.runAnimationGroup { ctx in
                ctx.duration = 0.13
                ctx.timingFunction = CAMediaTimingFunction(name: .easeOut)
                panel.animator().setFrame(frame, display: true)
            }
        } else {
            panel.setFrame(frame, display: panel.isVisible)
        }
        root.frame = NSRect(origin: .zero, size: frame.size)
        layoutViews()
    }

    /// The remembered anchor when it is still on a screen, else the bottom
    /// centre of the main screen, above the Dock.
    private func anchor() -> CGPoint {
        if let saved = UserDefaults.standard.string(forKey: TypePanel.anchorKey), !renderMode {
            return NSPointFromString(saved)
        }
        guard let main = NSScreen.screens.first?.visibleFrame else { return .zero }
        return PillGeometry.defaultAnchor(visible: main)
    }

    // MARK: Yarn

    /// The cat's centre and the pill's frame in the root view's space.
    private var catAndPill: (cat: CGPoint, pill: CGRect) {
        let cat = buddy.convert(NSPoint(x: buddy.bounds.midX, y: buddy.bounds.midY), to: root)
        return (cat, pill.frame)
    }

    /// Where the yarn ball's string leaves the pill for a target (screen
    /// space): the pill's edge next to the cat that faces it (YarnTie); nil
    /// while the pill is not on screen.
    func yarnTie(toward target: CGPoint) -> YarnTie? {
        guard panel.isVisible, !renderMode, panel.occlusionState.contains(.visible) else { return nil }
        let (cat, frame) = catAndPill
        let o = panel.frame.origin
        let shift = { (p: CGPoint) in CGPoint(x: p.x + o.x, y: p.y + o.y) }
        return YarnTie.toward(target, pill: frame.offsetBy(dx: o.x, dy: o.y), cat: shift(cat))
    }

    /// The pill's frame on screen, or nil while it is not shown.
    var pillScreenFrame: CGRect? {
        guard panel.isVisible, !renderMode else { return nil }
        return catAndPill.pill.offsetBy(dx: panel.frame.minX, dy: panel.frame.minY)
    }

    /// For renders: the same in the root view's space, for a target there.
    func yarnTieInRoot(toward target: CGPoint) -> YarnTie {
        let (cat, frame) = catAndPill
        return YarnTie.toward(target, pill: frame, cat: cat)
    }

    private func watchYarnAnchor() {
        let names: [Notification.Name] = [NSWindow.didMoveNotification, NSWindow.didResizeNotification,
                                          NSWindow.didChangeOcclusionStateNotification]
        for name in names {
            NotificationCenter.default.addObserver(forName: name, object: panel, queue: .main) { [weak self] _ in
                self?.onYarnAnchorChanged?()
            }
        }
    }

    // MARK: Offscreen render (--render-ui)

    /// Sets a look for an offscreen render: nothing is shown or focused.
    func prepareRender(expanded: Bool, text: String, result: DisplayLine?, hover: Bool, mode: Mode,
                       confirm: (question: String, detail: String, ring: CGFloat)? = nil,
                       engineDown down: Bool = false,
                       face: Bool = false, buddy expression: BuddyExpression? = nil,
                       watch: CGVector? = nil, reply: String? = nil, settled: Bool = false,
                       muted: Bool = false, handsFree: Bool = false) {
        setMuted(muted)
        setHandsFreeListening(handsFree)
        renderSettled = settled
        renderWatch = watch
        renderExpanded = expanded
        renderFace = face
        renderBuddy = expression
        model = CommandFieldModel()
        field.stringValue = text
        setMode(mode)
        engineDown = down
        resultShown = false
        refreshLineText()
        if let result {
            showLine(DisplayLine(text: result.text, style: result.style, hideAfter: nil, action: result.action,
                                 said: result.said))
        }
        replyCard = ReplyCard()
        replyLayout = nil
        if let reply {
            replyCard.show(Reply(text: reply), now: 0)
            replyLabel.stringValue = reply
            replyLayout = fitReply(reply)
            replyClose.set(shown: true, animated: false)
        }
        if let confirm {
            _ = fitConfirm(question: confirm.question, detail: confirm.detail)
            confirmQuestion.stringValue = confirm.question
            confirmDetail.stringValue = confirm.detail.isEmpty ? TypePanel.confirmHint : confirm.detail
            renderRing = confirm.ring
            confirmRow.isHidden = false
        }
        let size = PillGeometry.panelSize(pillWidth: pillWidth, above: above, pillHeight: pillHeight)
        root.frame = NSRect(origin: .zero, size: size)
        layoutViews()
        closeDot.set(shown: hover, animated: false)
    }

    /// The root view, for an offscreen render (taken out of the panel, so
    /// the window's own background is not drawn behind it).
    var renderView: NSView {
        if root.window != nil { panel.contentView = NSView() }
        return root
    }
}
