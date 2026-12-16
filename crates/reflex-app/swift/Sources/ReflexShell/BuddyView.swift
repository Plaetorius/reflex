// Draws Reflex's face (a BuddyPose from ReflexShellCore) at the pill's
// leading edge: a small lavender disc with two eyes and a tiny mouth.
// Drawing only: the expression, blink and glance are decided in Buddy.
// Clicks go through to the pill.

import AppKit
import ReflexShellCore

final class BuddyView: NSView {
    var pose = BuddyPose() { didSet { if pose != oldValue { needsDisplay = true } } }
    /// Dry run: a dashed outline and quieter colours, like the pill.
    var dry = false { didSet { if dry != oldValue { needsDisplay = true } } }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override var isFlipped: Bool { false }

    private static let ink = NSColor(calibratedRed: 0.13, green: 0.09, blue: 0.28, alpha: 1)

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let p = pose
        let d = Buddy.diameter
        let c = CGPoint(x: bounds.midX, y: bounds.midY + p.bounce)
        let quiet: CGFloat = dry ? 0.55 : 1
        ctx.saveGState()
        ctx.translateBy(x: c.x, y: c.y)
        ctx.rotate(by: p.tilt * .pi / 180)

        // The face: a soft lavender disc, lit from the top.
        let disc = NSBezierPath(ovalIn: NSRect(x: -d / 2, y: -d / 2, width: d, height: d))
        let top = NSColor(calibratedRed: 0.86, green: 0.83, blue: 1.0, alpha: dry ? 0.55 : 1)
        let bottom = NSColor(calibratedRed: 0.66, green: 0.59, blue: 0.98, alpha: dry ? 0.55 : 1)
        NSGradient(starting: bottom, ending: top)?.draw(in: disc, angle: 90)
        if dry {
            disc.lineWidth = 0.9
            disc.setLineDash([2, 1.6], count: 2, phase: 0)
            NSColor.secondaryLabelColor.withAlphaComponent(0.8).setStroke()
            disc.stroke()
        } else {
            NSColor(calibratedRed: 0.36, green: 0.28, blue: 0.82, alpha: 0.45).setStroke()
            disc.lineWidth = 0.7
            disc.stroke()
        }

        let ink = BuddyView.ink.withAlphaComponent(quiet)
        ink.setFill()
        ink.setStroke()
        let eyeY: CGFloat = 1.2, eyeX: CGFloat = 3.5
        for side in [-1.0, 1.0] as [CGFloat] {
            let e = CGPoint(x: side * eyeX + p.look.dx, y: eyeY + p.look.dy)
            switch p.eyes {
            case .dots:
                let w = 2.9 * p.eyeScale
                let h = max(0.6, 3.7 * p.eyeScale * p.open)
                NSBezierPath(ovalIn: NSRect(x: e.x - w / 2, y: e.y - h / 2, width: w, height: h)).fill()
                // A tiny highlight makes the eyes shine.
                if p.open > 0.6 {
                    NSColor.white.withAlphaComponent(0.9 * quiet).setFill()
                    NSBezierPath(ovalIn: NSRect(x: e.x - w / 2 + 0.6, y: e.y + h / 2 - 1.7, width: 1.1, height: 1.1)).fill()
                    ink.setFill()
                }
            case .happy:
                arc(at: e, width: 3.6, depth: 1.5, up: true)
            case .closed:
                arc(at: CGPoint(x: e.x, y: e.y - 0.4), width: 3.4, depth: 1.1, up: false)
            }
        }

        // Brows.
        switch p.brows {
        case .none: break
        case .question:
            line(from: CGPoint(x: eyeX - 1.6, y: eyeY + 3.6), to: CGPoint(x: eyeX + 1.6, y: eyeY + 4.4))
        case .apologetic:
            for side in [-1.0, 1.0] as [CGFloat] {
                line(from: CGPoint(x: side * (eyeX + 1.6), y: eyeY + 2.6), to: CGPoint(x: side * (eyeX - 1.4), y: eyeY + 3.5))
            }
        }

        // Blush.
        if p.blush > 0 {
            NSColor.systemPink.withAlphaComponent(0.45 * p.blush * quiet).setFill()
            for side in [-1.0, 1.0] as [CGFloat] {
                NSBezierPath(ovalIn: NSRect(x: side * 6 - 1.6, y: -2.2, width: 3.2, height: 1.8)).fill()
            }
            ink.setFill()
        }

        // Mouth.
        let m = CGPoint(x: p.look.dx * 0.4, y: -3.9)
        if p.mouthOpen > 0 {
            let w: CGFloat = 2.2 + p.mouthOpen, h: CGFloat = 1.4 + 1.4 * p.mouthOpen
            NSBezierPath(ovalIn: NSRect(x: m.x - w / 2, y: m.y - h / 2, width: w, height: h)).fill()
        } else {
            let w: CGFloat = 4.6
            let path = NSBezierPath()
            path.move(to: CGPoint(x: m.x - w / 2, y: m.y + 0.3))
            path.curve(to: CGPoint(x: m.x + w / 2, y: m.y + 0.3),
                       controlPoint1: CGPoint(x: m.x - w / 4, y: m.y + 0.3 - 2.4 * p.smile),
                       controlPoint2: CGPoint(x: m.x + w / 4, y: m.y + 0.3 - 2.4 * p.smile))
            path.lineWidth = 1.25
            path.lineCapStyle = .round
            path.stroke()
        }
        ctx.restoreGState()

        if p.sleepZ {
            let z = NSAttributedString(string: "z", attributes: [
                .font: NSFont.systemFont(ofSize: 7, weight: .bold),
                .foregroundColor: NSColor.secondaryLabelColor.withAlphaComponent(quiet)])
            z.draw(at: CGPoint(x: c.x + d / 2 - 1, y: c.y + d / 2 - 6))
        }
    }

    /// A small arc: up (^) or down (u).
    private func arc(at e: CGPoint, width: CGFloat, depth: CGFloat, up: Bool) {
        let path = NSBezierPath()
        let s: CGFloat = up ? 1 : -1
        path.move(to: CGPoint(x: e.x - width / 2, y: e.y - s * depth / 2))
        path.curve(to: CGPoint(x: e.x + width / 2, y: e.y - s * depth / 2),
                   controlPoint1: CGPoint(x: e.x - width / 4, y: e.y + s * depth),
                   controlPoint2: CGPoint(x: e.x + width / 4, y: e.y + s * depth))
        path.lineWidth = 1.2
        path.lineCapStyle = .round
        path.stroke()
    }

    private func line(from a: CGPoint, to b: CGPoint) {
        let path = NSBezierPath()
        path.move(to: a)
        path.line(to: b)
        path.lineWidth = 0.9
        path.lineCapStyle = .round
        path.stroke()
    }
}
