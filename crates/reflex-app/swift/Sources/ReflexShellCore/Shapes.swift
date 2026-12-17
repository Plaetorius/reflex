// Shapes drawn over the screen (`shape` / `shape_move` / `shape_clear`),
// without AppKit: which are held and until when (ShapeBoard), where each
// one's parts go (ShapeGeometry: the box or loop, the arrow, the number
// badge, the label, the menu-bar strip they keep out of) and when the small
// X that closes the drawings shows (CloseHover). The window (ReflexShell's
// ShapesOverlay) draws what this says, in the yarn look of the loop and
// the show-me steps. Drawing only: nothing here presses or sends anything,
// except the X, which tells the engine the drawings were closed.
//
// Space is AppKit's (y up) unless it says otherwise.

import CoreGraphics
import Foundation
import ReflexProtocol

/// One shape held on screen.
public struct HeldShape: Equatable, Sendable {
    public var shape: ScreenShape
    /// When it was first drawn (a move does not draw it again).
    public let shownAt: Double
    public let deadline: Double
}

/// The shapes shown now, in the order they came. A `shape` with an id
/// already shown replaces it (in its place); each goes when its hold runs
/// out, on `shape_clear`, a new request or the X.
public struct ShapeBoard: Equatable, Sendable {
    public private(set) var shapes: [HeldShape] = []

    public init() {}

    public var isEmpty: Bool { shapes.isEmpty }

    /// The next hold to run out.
    public var nextDeadline: Double? { shapes.map(\.deadline).min() }

    public mutating func add(_ s: ScreenShape, now: Double) {
        let held = HeldShape(shape: s, shownAt: now, deadline: now + Double(s.holdMs) / 1000)
        if let i = shapes.firstIndex(where: { $0.shape.id == s.id }) {
            shapes[i] = held
        } else {
            shapes.append(held)
        }
    }

    /// `shape_move`: the shape keeps its kind, label, number and hold; an
    /// arrow's end moves with its frame. False when no such shape shows.
    @discardableResult
    public mutating func move(id: String, to f: CircleFrame) -> Bool {
        guard let i = shapes.firstIndex(where: { $0.shape.id == id }) else { return false }
        let s = shapes[i].shape
        let dx = f.x - s.x, dy = f.y - s.y
        shapes[i].shape = ScreenShape(id: s.id, kind: s.kind, x: f.x, y: f.y, w: f.w, h: f.h,
                                toX: s.toX.map { $0 + dx }, toY: s.toY.map { $0 + dy },
                                label: s.label, number: s.number, holdMs: s.holdMs)
        return true
    }

    /// One shape, or every one (nil). True when something went.
    @discardableResult
    public mutating func clear(id: String? = nil) -> Bool {
        let before = shapes.count
        if let id { shapes.removeAll { $0.shape.id == id } } else { shapes.removeAll() }
        return shapes.count != before
    }

    /// Drops the shapes whose hold ran out. True when something went.
    @discardableResult
    public mutating func tick(now: Double) -> Bool {
        let before = shapes.count
        shapes.removeAll { now >= $0.deadline }
        return shapes.count != before
    }
}

/// A shape placed on screen (AppKit space): what is drawn and where.
public struct PlacedShape: Equatable, Sendable {
    public let id: String
    public let kind: ShapeKind
    /// The element's frame (for an arrow, where it starts from).
    public let frame: CGRect
    /// An arrow's line; nil for the other kinds.
    public let arrow: StepArrow?
    public let label: String?
    public let number: Int?
    /// Everything it covers, for hovering and redrawing.
    public let extent: CGRect

    public init(id: String, kind: ShapeKind, frame: CGRect, arrow: StepArrow?, label: String?, number: Int?,
                extent: CGRect) {
        self.id = id
        self.kind = kind
        self.frame = frame
        self.arrow = arrow
        self.label = label
        self.number = number
        self.extent = extent
    }

    /// The same shape moved by (`dx`, `dy`) (into a window's space).
    public func offsetBy(dx: CGFloat, dy: CGFloat) -> PlacedShape {
        PlacedShape(id: id, kind: kind, frame: frame.offsetBy(dx: dx, dy: dy),
                    arrow: arrow.map {
                        StepArrow(start: CGPoint(x: $0.start.x + dx, y: $0.start.y + dy),
                                  end: CGPoint(x: $0.end.x + dx, y: $0.end.y + dy))
                    },
                    label: label, number: number, extent: extent.offsetBy(dx: dx, dy: dy))
    }
}

public enum ShapeGeometry {
    /// The menu-bar strip is at least this tall (a hidden menu bar still
    /// slides down there).
    public static let minMenuBar: CGFloat = 24
    /// The number badge's size.
    public static let badgeSide: CGFloat = 22
    /// Gap between a shape and its label.
    public static let labelGap: CGFloat = 8
    /// The box ring is drawn this far outside the element.
    public static let ringOutset: CGFloat = 4

    /// A display's menu-bar strip: its top, down to the visible area (at
    /// least `minMenuBar`).
    public static func menuBarStrip(frame: CGRect, visible: CGRect) -> CGRect {
        let h = max(frame.maxY - visible.maxY, minMenuBar)
        return CGRect(x: frame.minX, y: frame.maxY - h, width: frame.width, height: h)
    }

    /// Where a display's shapes may be drawn: all of it but the menu-bar
    /// strip.
    public static func drawable(frame: CGRect, visible: CGRect) -> CGRect {
        let strip = menuBarStrip(frame: frame, visible: visible)
        return CGRect(x: frame.minX, y: frame.minY, width: frame.width, height: strip.minY - frame.minY)
    }

    /// The shape in AppKit space, or nil when any part of it is in a
    /// menu-bar strip (it is dropped, never drawn there) or on no display.
    public static func place(_ s: ScreenShape, mainHeight: CGFloat, screens: [(frame: CGRect, visible: CGRect)]) -> PlacedShape? {
        let frame = ScreenSpace.appKit(CGRect(x: s.x, y: s.y, width: s.w, height: s.h), mainHeight: mainHeight)
        let strips = screens.map { menuBarStrip(frame: $0.frame, visible: $0.visible) }
        func inStrip(_ r: CGRect) -> Bool { strips.contains { $0.intersects(r) || $0.contains(r.origin) } }
        func onScreen(_ p: CGPoint) -> Bool { screens.contains { $0.frame.contains(p) } }
        guard onScreen(CGPoint(x: frame.midX, y: frame.midY)), !inStrip(frame) else { return nil }
        var arrow: StepArrow?
        var extent = frame.insetBy(dx: -(ringOutset + 4), dy: -(ringOutset + 4))
        switch s.kind {
        case .arrow:
            guard let tx = s.toX, let ty = s.toY else { return nil }
            let end = CGPoint(x: tx, y: mainHeight - ty)
            guard onScreen(end), !inStrip(CGRect(origin: end, size: .zero)) else { return nil }
            let start = frame.width > 0 || frame.height > 0
                ? StepArrow.edge(of: frame.insetBy(dx: -ringOutset, dy: -ringOutset), toward: end)
                : CGPoint(x: frame.minX, y: frame.minY)
            let a = StepArrow(start: start, end: end)
            guard a.length >= 4 else { return nil }
            // The line itself stays out of the strips too.
            let line = CGRect(x: min(start.x, end.x), y: min(start.y, end.y),
                              width: abs(end.x - start.x), height: abs(end.y - start.y))
            guard !inStrip(line) else { return nil }
            arrow = a
            extent = line.insetBy(dx: -StepArrow.headLength - 4, dy: -StepArrow.headLength - 4)
        case .circle:
            extent = YarnLoop.box(for: frame, within: .null).insetBy(dx: -6, dy: -6)
        case .box, .label:
            break
        }
        return PlacedShape(id: s.id, kind: s.kind, frame: frame, arrow: arrow, label: s.label, number: s.number,
                           extent: extent)
    }

    /// The number badge: centred on the shape's top-left corner (an
    /// arrow's start), kept inside `bounds`.
    public static func numberRect(for p: PlacedShape, bounds: CGRect) -> CGRect {
        let corner: CGPoint
        switch p.kind {
        case .arrow: corner = p.arrow?.start ?? CGPoint(x: p.frame.minX, y: p.frame.maxY)
        case .circle:
            let b = YarnLoop.box(for: p.frame, within: .null)
            corner = CGPoint(x: b.minX + 4, y: b.maxY - 4)
        default: corner = CGPoint(x: p.frame.minX - ringOutset, y: p.frame.maxY + ringOutset)
        }
        let r = CGRect(x: corner.x - badgeSide / 2, y: corner.y - badgeSide / 2, width: badgeSide, height: badgeSide)
        return clamp(r, into: bounds)
    }

    /// A label's capsule of `size`: for a `label` shape, centred on its
    /// frame; else under the shape (over it when there is no room), its
    /// leading edge on the shape's; an arrow's at its end. Kept inside
    /// `bounds`.
    public static func labelRect(size: CGSize, for p: PlacedShape, bounds: CGRect) -> CGRect {
        let box: CGRect
        switch p.kind {
        case .label:
            return clamp(CGRect(x: p.frame.midX - size.width / 2, y: p.frame.midY - size.height / 2,
                                width: size.width, height: size.height), into: bounds)
        case .arrow:
            let e = p.arrow?.end ?? CGPoint(x: p.frame.midX, y: p.frame.midY)
            box = CGRect(x: e.x - 6, y: e.y - 6, width: 12, height: 12)
        case .circle: box = YarnLoop.box(for: p.frame, within: .null)
        case .box: box = p.frame.insetBy(dx: -ringOutset, dy: -ringOutset)
        }
        var y = box.minY - labelGap - size.height
        if y < bounds.minY + 4 { y = box.maxY + labelGap }
        return clamp(CGRect(x: box.minX, y: y, width: size.width, height: size.height), into: bounds)
    }

    /// `r` moved (and cut when bigger) to lie inside `bounds`, 4 pt in.
    public static func clamp(_ r: CGRect, into bounds: CGRect) -> CGRect {
        let a = bounds.insetBy(dx: 4, dy: 4)
        guard !a.isNull, a.width > 0, a.height > 0 else { return r }
        let w = min(r.width, a.width), h = min(r.height, a.height)
        let x = min(max(r.minX, a.minX), a.maxX - w)
        let y = min(max(r.minY, a.minY), a.maxY - h)
        return CGRect(x: x, y: y, width: w, height: h)
    }
}

/// When the X that closes the drawings shows: while the pointer is over a
/// held drawing (or near it), and a moment after it leaves so it can be
/// reached; it stays while the pointer is on it.
public struct CloseHover: Equatable, Sendable {
    /// How near a drawing counts as over it.
    public static let margin: CGFloat = 16
    /// How long it stays after the pointer leaves.
    public static let grace: Double = 0.8
    /// The X's size.
    public static let side: CGFloat = 22

    /// The X shown now (screen space), or nil.
    public private(set) var shown: CGRect?
    private var leftAt: Double?

    public init() {}

    /// Where the X goes for a drawing covering `extent`: on its top-right
    /// corner, a little outside, kept inside `area` (the display's visible
    /// part: never in the menu bar).
    public static func xRect(for extent: CGRect, area: CGRect) -> CGRect {
        let r = CGRect(x: extent.maxX - side / 2 + 4, y: extent.maxY - side / 2 + 4, width: side, height: side)
        return ShapeGeometry.clamp(r, into: area.insetBy(dx: -4, dy: -4))
    }

    /// The pointer moved (or time passed). `drawings`: each held drawing's
    /// extent and the area its X keeps inside. Returns the X to show.
    public mutating func update(pointer p: CGPoint, drawings: [(extent: CGRect, area: CGRect)], now: Double) -> CGRect? {
        guard !drawings.isEmpty else {
            shown = nil
            leftAt = nil
            return nil
        }
        if let d = drawings.first(where: { $0.extent.insetBy(dx: -CloseHover.margin, dy: -CloseHover.margin).contains(p) }) {
            shown = CloseHover.xRect(for: d.extent, area: d.area)
            leftAt = nil
            return shown
        }
        if let s = shown, s.insetBy(dx: -4, dy: -4).contains(p) {
            leftAt = nil
            return shown
        }
        if shown != nil {
            if leftAt == nil { leftAt = now }
            if let l = leftAt, now - l >= CloseHover.grace {
                shown = nil
                leftAt = nil
            }
        }
        return shown
    }

    /// The drawings were closed or went.
    public mutating func reset() {
        shown = nil
        leftAt = nil
    }
}

/// When a new shape draws in: a loop goes round (YarnCircleTiming.draw),
/// an arrow draws out (StepArrowTiming.drawIn), the others fade in.
public enum ShapeTiming {
    public static let fadeIn: Double = 0.2

    public static func progress(_ kind: ShapeKind, since t: Double, reduced: Bool) -> CGFloat {
        if reduced { return 1 }
        switch kind {
        case .circle: return CGFloat(YarnCircleTiming.progress(sinceArrived: max(t, 0), reduced: false))
        case .arrow: return StepArrowTiming.progress(since: t, reduced: false)
        case .box, .label: return 1
        }
    }

    public static func alpha(since t: Double, reduced: Bool) -> CGFloat {
        CGFloat(min(max(t / fadeIn, 0), 1))
    }

    public static func animating(_ kind: ShapeKind, since t: Double, reduced: Bool) -> Bool {
        if t < fadeIn { return true }
        if reduced { return false }
        switch kind {
        case .circle: return t < YarnCircleTiming.draw
        case .arrow: return t < StepArrowTiming.drawIn
        case .box, .label: return false
        }
    }
}
