// The command field: the main input surface, in one of two forms that share
// this one panel and one CommandFieldModel (one submit path):
//
// - The request pill (default, "Show request pill" in the menu): a small
//   capsule (about 168 x 30 pt) that is always on screen, on every Space and
//   over full-screen apps. It does not take focus by existing. A click on it
//   or the shortcut (default Option+Space) expands it to a one-line field
//   (320 pt) that takes typing; after Return or Esc it collapses again. The
//   DRY / REAL badge at its left shows the mode and is a switch (the human's
//   choice): a click on it goes to Real input through the same path as the
//   menu (permission check, prompts, guidance; it stays dry when one is
//   missing) or back to dry run. A click on the badge never expands the
//   field; a drag that starts on it still moves the pill. REAL stays red,
//   and the menu bar's REAL indicator stays. Results show in a small line
//   attached above the pill (RequestDisplay decides the text and how long
//   it stays; nothing stays after a request ended). While the engine works
//   on a "Looking for …" / "Thinking…" notice, the line shows a spinner.
//   While the talk key is held it shows a pulsing microphone and
//   "Listening…", then the live partial transcript, then "Heard: …".
//   The engine's confirm prompt ("Did you mean: …?") is attached above the
//   pill too: Return or a spoken yes says yes, Esc or no says no, a ring shows the countdown. Its
//   text wraps and is never cut; it grows to fit (ConfirmFit) or, if too
//   long, showConfirm returns false and the separate panel is used. Yes is
//   refused until every word is on screen. It
//   takes key while open and, like submit, gives the keyboard back before
//   the answer is sent (ConfirmPrompt decides the order).
//   Drag it anywhere on its background; the spot is remembered and kept on
//   a screen. Hover shows a small close button; right-click has Hide pill,
//   Reset position and Permissions….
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
/// (no movement) is reported with where it was (PillClick decides: the
/// badge switches the mode, elsewhere expands), a right-click shows the
/// pill's menu. The
/// drag is tracked here rather than left to the window server, so it works
/// the same on a non-activating panel that is not key.
private class DragSurfaceBase: NSView {
    var onClick: (NSPoint) -> Void = { _ in }
    var onDragEnd: () -> Void = {}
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
                moved = true
                window.setFrameOrigin(NSPoint(x: origin.x + dx, y: origin.y + dy))
            }
        }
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

/// The DRY / REAL badge, drawn (so it renders offscreen too). It is a
/// switch: clicks reach the surface under it (so a drag still moves the
/// pill) and PillClick sends a click here to the mode switch. Hovering
/// highlights it and shows the pointing hand.
private final class BadgeView: NSView {
    var mode: Mode = .dryRun { didSet { needsDisplay = true } }
    var hovered = false { didSet { needsDisplay = true } }
    private var area: NSTrackingArea?
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let area { removeTrackingArea(area) }
        let a = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .mouseMoved, .activeAlways, .inVisibleRect],
                               owner: self, userInfo: nil)
        addTrackingArea(a)
        area = a
    }

    override func mouseEntered(with event: NSEvent) {
        hovered = true
        NSCursor.pointingHand.set()
    }
    override func mouseMoved(with event: NSEvent) { NSCursor.pointingHand.set() }
    override func mouseExited(with event: NSEvent) {
        hovered = false
        NSCursor.arrow.set()
    }

    override func draw(_ dirtyRect: NSRect) {
        let real = mode == .real
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5),
                                xRadius: bounds.height / 2, yRadius: bounds.height / 2)
        let fill: NSColor = real
            ? (hovered ? NSColor.systemRed.blended(withFraction: 0.2, of: .white) ?? .systemRed : .systemRed)
            : NSColor.labelColor.withAlphaComponent(hovered ? 0.22 : 0.12)
        fill.setFill()
        path.fill()
        if hovered {
            (real ? NSColor.white.withAlphaComponent(0.6) : NSColor.controlAccentColor.withAlphaComponent(0.8)).setStroke()
            path.lineWidth = 1
            path.stroke()
        }
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 8.5, weight: .bold),
            .foregroundColor: real ? NSColor.white : NSColor.secondaryLabelColor,
            .kern: 0.4,
        ]
        let s = NSAttributedString(string: ResultLine.badge(mode), attributes: attrs)
        let size = s.size()
        s.draw(at: NSPoint(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2))
    }
}

/// The close button shown on hover.
private final class CloseDot: NSView {
    var onPress: () -> Void = {}
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { onPress() }
    override func draw(_ dirtyRect: NSRect) {
        let r = bounds.insetBy(dx: 1, dy: 1)
        let circle = NSBezierPath(ovalIn: r)
        NSColor.windowBackgroundColor.setFill()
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
    var fraction: CGFloat = 1 { didSet { needsDisplay = true } }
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
        NSColor.controlAccentColor.setStroke()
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

/// The panel's root: lays the pill, the result line and the close button
/// out from its current size (also during the expand animation), and shows
/// the close button on hover.
private final class PillRoot: NSView {
    var layoutPill: () -> Void = {}
    var onHover: (Bool) -> Void = { _ in }
    private var area: NSTrackingArea?

    override func resizeSubviews(withOldSize oldSize: NSSize) { layoutPill() }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let area { removeTrackingArea(area) }
        let a = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                               owner: self, userInfo: nil)
        addTrackingArea(a)
        area = a
    }

    override func mouseEntered(with event: NSEvent) { onHover(true) }
    override func mouseExited(with event: NSEvent) { onHover(false) }
}

final class TypePanel: NSObject, NSWindowDelegate, NSTextFieldDelegate {
    private let panel: CommandPanelWindow
    private let root = PillRoot()
    private let field = PillField(string: "")
    private let glyph = GlyphView()
    private let badge = BadgeView()
    private let surface = DragSurface()
    private let resultSurface = DragSurface()
    private let resultLabel = PassThroughLabel(labelWithString: "")
    private let restartButton = NSButton(title: "Restart", target: nil, action: nil)
    private let closeDot = CloseDot()
    private let spinner = SpinnerView()
    private let mic = MicGlyph()
    private let confirmContent = ConfirmView()
    private let confirmQuestion = PassThroughLabel(labelWithString: "")
    private let confirmDetail = PassThroughLabel(labelWithString: "")
    private let ring = RingView()
    private let yesButton = KeyButton(title: "Yes", key: "⏎", prominent: true)
    private let noButton = KeyButton(title: "No", key: "esc", prominent: false)
    private let pill: NSView
    private let resultRow: NSView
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
    private(set) var model = CommandFieldModel()
    private let renderMode: Bool

    private var engineDown = false
    private var resultShown = false
    private var resultGeneration = 0
    private var hovering = false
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
    /// A click on the badge: switch the mode (the shell runs the menu's
    /// Dry run or Real input path for the mode shown).
    var onToggleMode: (Mode) -> Void = { _ in }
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
            contentRect: NSRect(origin: .zero, size: PillGeometry.panelSize(expanded: false, resultWidth: nil)),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: true)

        // The pill: badge, field, return mark, all on the drag surface.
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
        surface.addSubview(badge)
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

        // The result line, attached above.
        resultLabel.font = .systemFont(ofSize: 11)
        resultLabel.lineBreakMode = .byTruncatingTail
        resultLabel.maximumNumberOfLines = 1
        restartButton.controlSize = .mini
        restartButton.bezelStyle = .inline
        restartButton.font = .systemFont(ofSize: 10, weight: .medium)
        restartButton.sizeToFit()
        restartButton.isHidden = true
        resultSurface.addSubview(resultLabel)
        resultSurface.addSubview(restartButton)
        let rowRadius = PillGeometry.resultHeight / 2
        if renderMode {
            let solid = SolidCapsule()
            solid.radius = rowRadius
            resultSurface.frame = solid.bounds
            resultSurface.autoresizingMask = [.width, .height]
            solid.addSubview(resultSurface)
            resultRow = solid
        } else {
            resultRow = glassCapsule(content: resultSurface, radius: rowRadius)
        }
        resultRow.isHidden = true
        closeDot.isHidden = true
        resultSurface.addSubview(spinner)
        spinner.isHidden = true
        resultSurface.addSubview(mic)
        mic.isHidden = true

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
        for s in [surface, resultSurface] {
            s.onClick = { [weak self, weak s] p in
                guard let self, let s else { return }
                self.clicked(at: p, in: s)
            }
            s.onDragEnd = { [weak self] in self?.dragEnded() }
            s.onMenu = { [weak self] e, v in self?.showMenu(e, in: v) }
        }
        closeDot.onPress = { [weak self] in self?.onHide() }
        confirmContent.onDragEnd = { [weak self] in self?.dragEnded() }
        confirmContent.onAnswer = { [weak self] yes in self?.answerConfirm(yes) }
        yesButton.onPress = { [weak self] in self?.answerConfirm(true) }
        noButton.onPress = { [weak self] in self?.answerConfirm(false) }

        root.frame = NSRect(origin: .zero, size: panel.frame.size)
        root.addSubview(resultRow)
        root.addSubview(confirmRow)
        root.addSubview(pill)
        root.addSubview(closeDot)
        root.layoutPill = { [weak self] in self?.layoutViews() }
        root.onHover = { [weak self] on in
            self?.hovering = on
            self?.closeDot.isHidden = !(on && (self?.model.pinned ?? false))
        }
        panel.contentView = root
        layoutViews()
        refreshTooltip()

        NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in self?.place(animated: false) }
    }

    // MARK: Inputs

    /// The global shortcut: focuses the pill (expanding it), or gives the
    /// keyboard back when the field already has it.
    func toggle() { apply(model.toggle(current: field.stringValue)) }

    /// The menu item, or Edit last transcript (with the transcript).
    func show(prefill: String = "", purpose: CommandPurpose = .request) {
        apply(model.open(prefill: prefill, purpose: purpose))
    }

    /// Show request pill on or off.
    func setPinned(_ on: Bool) { apply(model.setPinned(on)) }
    var pinned: Bool { model.pinned }

    /// The engine said hello (true) or exited (false).
    func setEngineUp(_ up: Bool) { apply(model.engine(up: up)) }

    /// The DRY / REAL badge: shows the mode, and a click on it switches.
    func setMode(_ mode: Mode) {
        badge.mode = mode
        layoutViews()
    }

    /// The badge's tooltip, for the mode it shows.
    private var badgeTooltip: String {
        badge.mode == .real ? "Real input is ON. Click to go back to dry run."
            : "Dry run: nothing is sent. Click to turn on Real input."
    }

    /// A result line attached to the pill (only while the pill is shown),
    /// in small type. `line.hideAfter` says when it hides (nil: it stays,
    /// only while a request is busy); a progress line shows a spinner.
    /// `attributed` overrides the
    /// text's look (a corrected transcript).
    func showLine(_ line: DisplayLine, attributed: NSAttributedString? = nil) {
        resultGeneration += 1
        let mine = resultGeneration
        currentLine = line
        lineStyle = line.style
        let colour: NSColor
        switch line.style {
        case .subtle: colour = .secondaryLabelColor
        case .failure: colour = NSColor.systemRed.blended(withFraction: 0.15, of: .labelColor) ?? .systemRed
        default: colour = .labelColor
        }
        let text = NSMutableAttributedString(
            attributedString: attributed ?? NSAttributedString(string: line.text, attributes: [.foregroundColor: colour]))
        if line.action != nil {
            // Says the line can be clicked (it opens Microphone settings).
            text.append(NSAttributedString(string: "   "))
            text.append(NSAttributedString(string: "Open Settings ›", attributes: [
                .foregroundColor: NSColor.controlAccentColor, .underlineStyle: NSUnderlineStyle.single.rawValue]))
        }
        resultLabel.attributedStringValue = TypePanel.small(text)
        resultLabel.toolTip = line.action == nil ? line.text : line.text + "\nClick to open Microphone settings."
        resultShown = !line.text.isEmpty
        setSpinner(line.style == .progress, listening: line.style == .listening)
        place(animated: false)
        guard let wait = line.hideAfter else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + wait) { [weak self] in
            guard let self, self.resultGeneration == mine else { return }
            self.resultShown = false
            self.currentLine = nil
            self.setSpinner(false)
            self.place(animated: false)
            self.onLineHidden(line)
        }
    }

    /// The dots for a progress line, the pulsing microphone while the talk
    /// key is held.
    private func setSpinner(_ on: Bool, listening: Bool = false) {
        spinner.isHidden = !on
        mic.isHidden = !listening
        mic.alpha = 1
        spinnerTimer?.invalidate()
        spinnerTimer = nil
        guard on || listening, !renderMode else { return }
        var t = 0.0
        spinnerTimer = Timer.scheduledTimer(withTimeInterval: listening ? 0.05 : 0.28, repeats: true) { [weak self] _ in
            guard let self else { return }
            if listening {
                t += 0.05
                self.mic.alpha = 0.55 + 0.45 * CGFloat((cos(t * 2 * .pi / 1.2) + 1) / 2)
            } else {
                self.spinner.phase += 1
            }
        }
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
        for e in effects {
            switch e {
            case .show(let id, let question, let detail):
                confirmQuestion.stringValue = question
                confirmQuestion.toolTip = question
                confirmDetail.stringValue = detail.isEmpty ? TypePanel.confirmHint : detail
                confirmDetail.toolTip = nil
                confirmRow.isHidden = false
                place(animated: false)
                // Key while open, so Return and Esc answer without a click.
                panel.makeKeyAndOrderFront(nil)
                // Yes only once every word is on screen.
                let fully = confirmFullyShown()
                confirmModel.shown(fully: fully)
                onConfirmShown(id, fully)
                panel.makeFirstResponder(confirmContent)
                confirmTimer?.invalidate()
                confirmTimer = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { [weak self] _ in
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
                guard !panel.isVisible, !panel.isKeyWindow else {
                    NSSound.beep()
                    continue
                }
                onConfirmSend(m)
            case .showPill:
                place(animated: false)
                if model.pinned { panel.orderFrontRegardless() }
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
    var engineDownShown: Bool { engineDown && !resultRow.isHidden }
    var frame: NSRect { panel.frame }

    /// The self-check types without a keyboard; the user never reaches this.
    func setTextForSelfCheck(_ text: String) { field.stringValue = text }
    func submitForSelfCheck() { apply(model.submit(field.stringValue)) }
    func upForSelfCheck() { apply(model.up(current: field.stringValue)) }

    @objc private func restartPressed() { onRestart() }

    private func clicked(at p: NSPoint, in view: NSView) {
        if view === resultSurface, resultShown, let action = currentLine?.action {
            onLineAction(action)
            return
        }
        let badgeFrame = view === surface ? badge.frame : .null
        switch PillClick.at(p, badge: badgeFrame, expanded: expanded) {
        case .toggleMode: onToggleMode(badge.mode)
        case .expand: if !model.isOpen { toggle() }
        case .none: break
        }
    }

    private func dragEnded() {
        guard model.pinned else { return }
        let clamped = PillGeometry.clamp(panel.frame, to: NSScreen.screens.map(\.visibleFrame))
        let anchor = PillGeometry.anchor(ofPanel: clamped)
        UserDefaults.standard.set(NSStringFromPoint(anchor), forKey: TypePanel.anchorKey)
        place(animated: false)
    }

    private func showMenu(_ event: NSEvent, in view: NSView) {
        let menu = NSMenu()
        for (title, sel) in [("Hide pill", #selector(menuHide)), ("Reset position", #selector(menuReset)),
                             ("Permissions…", #selector(menuPermissions))] {
            let i = NSMenuItem(title: title, action: sel, keyEquivalent: "")
            i.target = self
            menu.addItem(i)
        }
        NSMenu.popUpContextMenu(menu, with: event, for: view)
    }

    @objc private func menuHide() { onHide() }
    @objc private func menuPermissions() { onPermissions() }
    @objc private func menuReset() {
        UserDefaults.standard.removeObject(forKey: TypePanel.anchorKey)
        place(animated: false)
    }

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

    /// The pill became key on its own: it takes typing now.
    func windowDidBecomeKey(_ notification: Notification) {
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
        for effect in effects {
            switch effect {
            case .open(let prefill, _):
                field.stringValue = prefill
                place(animated: panel.isVisible)
                // Key, so the field gets the typing; Reflex is not activated.
                panel.makeKeyAndOrderFront(nil)
                panel.makeFirstResponder(field)
                field.currentEditor()?.selectedRange = NSRange(location: (prefill as NSString).length, length: 0)
            case .setText(let text):
                field.stringValue = text
                field.currentEditor()?.selectedRange = NSRange(location: (text as NSString).length, length: 0)
            case .showEngineDown:
                engineDown = true
                place(animated: false)
            case .hideEngineDown:
                engineDown = false
                place(animated: false)
            case .close:
                // End editing first so no field editor is left to take keys,
                // then clear the text and order the panel out. Ordering out
                // gives the keyboard back to the app in front.
                panel.makeFirstResponder(nil)
                field.stringValue = ""
                closeDot.isHidden = true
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
            case .showPill:
                place(animated: false)
                // Front, never key: the pill does not take focus by existing.
                panel.orderFrontRegardless()
            }
        }
    }

    private func refreshTooltip() {
        field.toolTip = "Return runs it · Esc closes · ↑↓ recent · \(shortcut) focuses"
        // Tooltips by area: the badge has its own (set in layoutViews).
        surface.toolTip = nil
    }

    // MARK: Layout

    private var expanded: Bool { renderExpanded ?? (model.isOpen || !model.pinned) }
    private var confirmShown: Bool { !confirmRow.isHidden }
    private var rowShown: Bool { !confirmShown && (engineDown || resultShown) }

    /// What sits above the pill: the confirm prompt, the result line, or
    /// nothing.
    private var above: CGSize? {
        if confirmShown { return confirmLayout.size }
        return resultWidth.map { CGSize(width: $0, height: PillGeometry.resultHeight) }
    }

    /// Result text in the pill's small type, cut with "…" at the end.
    private static func small(_ text: NSAttributedString) -> NSAttributedString {
        let s = NSMutableAttributedString(attributedString: text)
        let para = NSMutableParagraphStyle()
        para.lineBreakMode = .byTruncatingTail
        let all = NSRange(location: 0, length: s.length)
        s.addAttribute(.font, value: NSFont.systemFont(ofSize: 11), range: all)
        s.addAttribute(.paragraphStyle, value: para, range: all)
        if text.length > 0, text.attribute(.foregroundColor, at: 0, effectiveRange: nil) == nil {
            s.addAttribute(.foregroundColor, value: NSColor.labelColor, range: all)
        }
        return s
    }

    /// The result line's width, or nil when it is not shown.
    private var resultWidth: CGFloat? {
        guard rowShown else { return nil }
        let textW = resultLabel.attributedStringValue.size().width + (engineDown ? restartButton.frame.width + 8 : 0)
        return PillGeometry.resultWidth(forText: textW)
    }

    /// Lays the views out from the root's current size.
    private func layoutViews() {
        let m = PillGeometry.margin
        let b = root.bounds
        let h = PillGeometry.collapsed.height
        let target = PillGeometry.pillSize(expanded: expanded).width
        // During the animated resize the pill follows the panel's width.
        let pillW = (rowShown || confirmShown) ? min(target, b.width - 2 * m) : b.width - 2 * m
        if engineDown {
            resultLabel.attributedStringValue = TypePanel.small(NSAttributedString(
                string: "The engine is not running. Nothing is sent.",
                attributes: [.foregroundColor: NSColor.systemRed]))
        }
        pill.frame = NSRect(x: ((b.width - pillW) / 2).rounded(), y: m, width: pillW, height: h)
        let pb = pill.bounds
        // DRY / REAL on the left, the field, the return mark on the right.
        let badgeW: CGFloat = badge.mode == .real ? 32 : 28
        badge.frame = NSRect(x: 8, y: (h - 14) / 2, width: badgeW, height: 14)
        glyph.frame = NSRect(x: pb.width - 17 - 9, y: (h - 17) / 2, width: 17, height: 17)
        let fieldX = badge.frame.maxX + 7
        field.frame = NSRect(x: fieldX, y: (h - 17) / 2, width: max(10, glyph.frame.minX - 6 - fieldX), height: 17)
        field.font = .systemFont(ofSize: expanded ? 13 : 12.5)
        field.takesMouse = expanded
        surface.removeAllToolTips()
        surface.addToolTip(badge.frame.insetBy(dx: -4, dy: -6), owner: badgeTooltip as NSString, userData: nil)

        restartButton.isHidden = !engineDown
        resultRow.isHidden = !rowShown
        let rowW = min(resultWidth ?? 0, b.width - 2 * m)
        resultRow.frame = NSRect(x: ((b.width - rowW) / 2).rounded(), y: m + h + PillGeometry.resultGap,
                                 width: rowW, height: PillGeometry.resultHeight)
        let rh = PillGeometry.resultHeight
        let buttonW = engineDown ? restartButton.frame.width + 6 : 0
        let spinW: CGFloat = spinner.isHidden && mic.isHidden ? 0 : 22
        spinner.frame = NSRect(x: 9, y: (rh - 10) / 2, width: 18, height: 10)
        mic.frame = NSRect(x: 9, y: (rh - 16) / 2, width: 18, height: 16)
        resultLabel.frame = NSRect(x: 11 + spinW, y: (rh - 15) / 2, width: rowW - 22 - buttonW - spinW, height: 15)

        // The confirm prompt: ring, question, detail, No and Yes.
        let cs = confirmLayout.size
        confirmRow.frame = NSRect(x: ((b.width - cs.width) / 2).rounded(), y: m + h + PillGeometry.resultGap,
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
        restartButton.setFrameOrigin(NSPoint(x: rowW - 8 - restartButton.frame.width,
                                             y: (rh - restartButton.frame.height) / 2))
        closeDot.frame = NSRect(x: pill.frame.minX - 7, y: pill.frame.maxY - 9, width: 16, height: 16)
    }

    /// Sizes and places the panel. The pill keeps its anchor (bottom
    /// centre); it grows sideways and the result line grows upward. The
    /// pop-up sits near the top of the active screen instead.
    private func place(animated: Bool) {
        if engineDown { layoutViews() }  // sets the engine-down text before measuring
        let size = PillGeometry.panelSize(expanded: expanded, above: above)
        let screens = NSScreen.screens.map(\.visibleFrame)
        var frame: CGRect
        if model.pinned || renderExpanded != nil {
            frame = PillGeometry.panelFrame(anchor: anchor(), expanded: expanded, above: above)
            frame = PillGeometry.clamp(frame, to: screens)
        } else {
            let mouse = NSEvent.mouseLocation
            let screen = NSScreen.main
                ?? NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) })
                ?? NSScreen.screens.first
            guard let visible = screen?.visibleFrame else { return }
            frame = commandPanelFrame(visible: visible, size: size)
        }
        let reduceMotion = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        if animated && !reduceMotion && panel.isVisible && !renderMode {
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

    // MARK: Offscreen render (--render-ui)

    /// Sets a look for an offscreen render: nothing is shown or focused.
    func prepareRender(expanded: Bool, text: String, result: DisplayLine?, hover: Bool, mode: Mode,
                       badgeHover: Bool = false, confirm: (question: String, detail: String, ring: CGFloat)? = nil) {
        renderExpanded = expanded
        badge.hovered = badgeHover
        model = CommandFieldModel()
        field.stringValue = text
        setMode(mode)
        engineDown = false
        resultShown = false
        if let result {
            showLine(DisplayLine(text: result.text, style: result.style, hideAfter: nil, action: result.action))
        }
        if let confirm {
            _ = fitConfirm(question: confirm.question, detail: confirm.detail)
            confirmQuestion.stringValue = confirm.question
            confirmDetail.stringValue = confirm.detail.isEmpty ? TypePanel.confirmHint : confirm.detail
            renderRing = confirm.ring
            confirmRow.isHidden = false
        }
        let size = PillGeometry.panelSize(expanded: expanded, above: above)
        root.frame = NSRect(origin: .zero, size: size)
        layoutViews()
        closeDot.isHidden = !hover
    }

    /// The root view, for an offscreen render (taken out of the panel, so
    /// the window's own background is not drawn behind it).
    var renderView: NSView {
        if root.window != nil { panel.contentView = NSView() }
        return root
    }
}
