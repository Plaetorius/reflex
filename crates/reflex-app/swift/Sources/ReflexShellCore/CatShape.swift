// Reflex's cat, as shapes, without AppKit: the one flat head with two
// ears (the pill's face, BuddyView), its eyes, the menu-bar image's look
// for a state, and the app icon. Pure CoreGraphics, so the pill, the menu
// bar, the --render-ui stills and scripts/make-icon.swift all draw the
// same cat.

import CoreGraphics
import Foundation

public enum CatShape {
    /// The head's box in face coordinates (centre 0,0; about 20 pt wide):
    /// ears up to about y 11.
    public static let headRect = CGRect(x: -9.6, y: -8.2, width: 19.2, height: 15.6)
    /// Where the eyes sit (each side's centre) and their size at scale 1.
    public static let eyeX: CGFloat = 3.8
    public static let eyeY: CGFloat = -1.0
    public static let eyeSize = CGSize(width: 3.7, height: 6.3)

    /// The head and ears as one shape. Ear angles in degrees (0 upright,
    /// positive out and down, negative forward); `earPerk` makes them
    /// taller.
    public static func silhouette(earLeft: CGFloat = 0, earRight: CGFloat = 0, earPerk: CGFloat = 1) -> CGPath {
        var shape = CGPath(roundedRect: headRect, cornerWidth: 7.6, cornerHeight: 7.2, transform: nil)
        for (side, angle) in [(-1.0, earLeft), (1.0, earRight)] as [(CGFloat, CGFloat)] {
            let h = 6.4 * earPerk
            // Only the tip moves, turned about the middle of the base:
            // positive angles fold it out and down. The two base corners
            // stay inside the head, so the ear never comes away from it.
            let pivot = CGPoint(x: side * 5.5, y: 4.6)
            let deg = max(-30, min(60, angle))
            // A fold turns the tip less than the pose asks, so a flattened ear
            // still shows above the head.
            let a = -side * (deg > 0 ? deg * 0.6 : deg) * .pi / 180
            // A folded ear also lies lower, so its tip stays over the head
            // and never sticks out as a spike beside it.
            let fold = 1 - 0.25 * max(0, deg) / 45
            let dx = side * 2.1 * fold, dy = h * fold
            let tip = CGPoint(x: pivot.x + dx * cos(a) - dy * sin(a), y: pivot.y + dx * sin(a) + dy * cos(a))
            let tri = CGMutablePath()
            tri.move(to: CGPoint(x: side * 8.6, y: 1.8))
            tri.addLine(to: tip)
            tri.addLine(to: CGPoint(x: side * 2.0, y: 6.6))
            tri.closeSubpath()
            // Rounded tips: the triangle with its own round-joined stroke.
            let soft = tri.union(tri.copy(strokingWithWidth: 1.6, lineCap: .round, lineJoin: .round, miterLimit: 1))
            shape = shape.union(soft)
        }
        return shape
    }

    /// The two open eyes (upright capsules), scaled by `scale`.
    public static func eyes(scale: CGFloat = 1) -> CGPath {
        let p = CGMutablePath()
        let w = eyeSize.width * scale, h = eyeSize.height * scale
        for side in [-1.0, 1.0] as [CGFloat] {
            p.addRoundedRect(in: CGRect(x: side * eyeX - w / 2, y: eyeY - h / 2, width: w, height: h),
                             cornerWidth: w / 2, cornerHeight: w / 2)
        }
        return p
    }

    /// The whole cat's bounds (head and upright ears).
    public static var bounds: CGRect { silhouette().boundingBoxOfPath }
}

/// How the menu-bar cat shows the state, without words (the menu's first
/// line says it in words). Real input is the usual mode: a plain cat.
public struct MenuBarLook: Equatable, Sendable {
    /// Dry run (the exception): the cat as an outline.
    public var outlined: Bool
    /// Listening: a filled dot beside the cat.
    public var dot: Bool
    /// The engine is not running: the cat asleep (closed eyes).
    public var asleep: Bool
    /// The microphone is muted: a slash across the cat (no dot).
    public var muted: Bool

    public init(outlined: Bool = false, dot: Bool = false, asleep: Bool = false, muted: Bool = false) {
        self.outlined = outlined
        self.dot = dot
        self.asleep = asleep
        self.muted = muted
    }

    /// `listening`: the talk key is held, or hands-free listening is on.
    public static func of(dryRun: Bool, listening: Bool, engineUp: Bool, muted: Bool = false) -> MenuBarLook {
        let m = muted && engineUp
        return MenuBarLook(outlined: dryRun, dot: listening && engineUp && !m, asleep: !engineUp, muted: m)
    }

    /// The tooltip, in words.
    public static func toolTip(dryRun: Bool, listening: Bool, engineUp: Bool, muted: Bool = false) -> String {
        if !engineUp { return "Reflex: the engine is not running" }
        let mode = dryRun ? "dry run (nothing is sent)" : "real input"
        if muted { return "Reflex: microphone muted, \(mode)" }
        return listening ? "Reflex: listening, \(mode)" : "Reflex: \(mode)"
    }

    /// The image's size in points: the cat, and room for the dot.
    public var size: CGSize { CGSize(width: dot ? 24 : 18, height: 18) }

    /// Draws the look as one colour (a template image) into `ctx`, filling
    /// `size`.
    public func draw(in ctx: CGContext) {
        let cat = CatShape.bounds
        // The cat 15 pt tall, centred in the first 18 pt.
        let k = 15 / cat.height
        ctx.saveGState()
        ctx.translateBy(x: 9 - cat.midX * k, y: 9 - cat.midY * k)
        ctx.scaleBy(x: k, y: k)
        let head = CatShape.silhouette()
        ctx.setFillColor(CGColor(gray: 0, alpha: 1))
        ctx.setStrokeColor(CGColor(gray: 0, alpha: 1))
        if outlined {
            ctx.addPath(head)
            ctx.setLineWidth(1.25 / k)
            ctx.setLineJoin(.round)
            ctx.strokePath()
            if asleep { closedEyes(ctx, k: k) } else {
                ctx.addPath(CatShape.eyes(scale: 0.85))
                ctx.fillPath()
            }
        } else {
            ctx.addPath(head)
            ctx.fillPath()
            // The eyes cut out of the head.
            ctx.setBlendMode(.clear)
            if asleep { closedEyes(ctx, k: k) } else {
                ctx.addPath(CatShape.eyes())
                ctx.fillPath()
            }
            ctx.setBlendMode(.normal)
        }
        ctx.restoreGState()
        if muted {
            // A slash across the cat, with a clear edge so it reads.
            let a = CGPoint(x: 2.5, y: 2), b = CGPoint(x: 15.5, y: 16)
            ctx.setBlendMode(.clear)
            ctx.setLineWidth(3.6)
            ctx.setLineCap(.round)
            ctx.move(to: a)
            ctx.addLine(to: b)
            ctx.strokePath()
            ctx.setBlendMode(.normal)
            ctx.setStrokeColor(CGColor(gray: 0, alpha: 1))
            ctx.setLineWidth(1.6)
            ctx.move(to: a)
            ctx.addLine(to: b)
            ctx.strokePath()
        }
        if dot {
            ctx.setFillColor(CGColor(gray: 0, alpha: 1))
            ctx.fillEllipse(in: CGRect(x: 18.5, y: 6.5, width: 5, height: 5))
        }
    }

    private func closedEyes(_ ctx: CGContext, k: CGFloat) {
        for side in [-1.0, 1.0] as [CGFloat] {
            let x = side * CatShape.eyeX
            ctx.move(to: CGPoint(x: x - 2.2, y: CatShape.eyeY - 0.8))
            ctx.addLine(to: CGPoint(x: x + 2.2, y: CatShape.eyeY - 0.8))
        }
        ctx.setLineWidth(1.6)
        ctx.setLineCap(.round)
        ctx.strokePath()
    }
}

/// The app icon: the white cat on the dark indigo rounded square, on the
/// macOS icon grid (an 824 px body inside 1024, corner radius about 185).
public enum AppIconArt {
    /// Draws the icon filling a `side` x `side` context (y up).
    public static func draw(in ctx: CGContext, side: CGFloat) {
        let s = side / 1024
        ctx.saveGState()
        ctx.scaleBy(x: s, y: s)
        let body = CGRect(x: 100, y: 100, width: 824, height: 824)
        let squircle = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: CGColor(gray: 0, alpha: 0.35))
        ctx.addPath(squircle)
        ctx.setFillColor(CGColor(gray: 0, alpha: 1))
        ctx.fillPath()
        ctx.restoreGState()

        ctx.saveGState()
        ctx.addPath(squircle)
        ctx.clip()
        let space = CGColorSpaceCreateDeviceRGB()
        let top = CGColor(colorSpace: space, components: [0.16, 0.10, 0.42, 1])!
        let bottom = CGColor(colorSpace: space, components: [0.05, 0.05, 0.14, 1])!
        let bg = CGGradient(colorsSpace: space, colors: [top, bottom] as CFArray, locations: [0, 1])!
        ctx.drawLinearGradient(bg, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])

        // The cat, about 56% of the body wide, its head a little below the
        // centre so the ears balance it; the eyes cut out to the background.
        let cat = CatShape.bounds
        let k = 824 * 0.56 / cat.width
        ctx.translateBy(x: 512 - cat.midX * k, y: 512 - cat.midY * k - 6)
        ctx.scaleBy(x: k, y: k)
        ctx.beginTransparencyLayer(auxiliaryInfo: nil)
        ctx.addPath(CatShape.silhouette())
        ctx.setFillColor(CGColor(gray: 0.97, alpha: 1))
        ctx.fillPath()
        ctx.setBlendMode(.clear)
        ctx.addPath(CatShape.eyes())
        ctx.fillPath()
        ctx.endTransparencyLayer()
        ctx.restoreGState()
        ctx.restoreGState()
    }
}

/// The menu-bar cat's click, handled by the shell itself (not through the
/// status item's own menu, which stayed dead on one machine): the menu pops
/// up just under the button, and one line without content goes to stderr
/// for the click and one when the menu opens, so a dead click can be told
/// from a menu that opened.
public enum MenuBarClick {
    public static let clickLine = "menu: click"
    public static let openLine = "menu: opening"

    /// The menu's top-left in the button's own space: under its left edge,
    /// `gap` below it.
    public static func menuOrigin(buttonHeight: CGFloat, flipped: Bool, gap: CGFloat = 5) -> CGPoint {
        CGPoint(x: 0, y: flipped ? buttonHeight + gap : -gap)
    }
}
