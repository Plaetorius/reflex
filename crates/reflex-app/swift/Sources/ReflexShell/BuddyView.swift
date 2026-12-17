// Draws Reflex's face (a BuddyPose from ReflexShellCore) at the pill's
// leading edge: a flat, single-colour cat head (a soft rounded head with
// two pointed ears) and two big upright capsule eyes in the contrasting
// colour. Nothing else: every expression is the eyes and the ears. Drawing
// only; the expression, blink, glance and ear twitch are decided in Buddy.
// Clicks go through to the pill.

import AppKit
import ReflexShellCore

final class BuddyView: NSView {
    var pose = BuddyPose() { didSet { if pose != oldValue { needsDisplay = true } } }
    /// Dry run: the same silhouette as a quiet dashed outline.
    var dry = false { didSet { if dry != oldValue { needsDisplay = true } } }
    /// The microphone is muted: a small slashed-microphone badge.
    var muted = false { didSet { if muted != oldValue { needsDisplay = true } } }
    /// Hands-free listening is on now (and not muted): a small green
    /// listening badge.
    var handsFree = false { didSet { if handsFree != oldValue { needsDisplay = true } } }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    /// Near-black head and white eyes in light mode; white head and
    /// near-black eyes in dark mode (it reads best on the glass in both).
    private var colours: (head: NSColor, eyes: NSColor) {
        let dark = effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        let ink = NSColor(calibratedWhite: 0.09, alpha: 1), paper = NSColor(calibratedWhite: 0.97, alpha: 1)
        return dark ? (paper, ink) : (ink, paper)
    }

    /// The head and ears as one shape, in face coordinates (centre 0,0):
    /// the same cat as the menu bar's and the app icon's (CatShape).
    private func silhouette(_ p: BuddyPose) -> CGPath {
        CatShape.silhouette(earLeft: p.earLeft, earRight: p.earRight, earPerk: p.earPerk)
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let p = pose
        let (head, eyesColour) = colours
        let c = CGPoint(x: bounds.midX, y: bounds.midY - 2 + p.bounce)
        ctx.saveGState()
        ctx.translateBy(x: c.x, y: c.y)
        ctx.rotate(by: p.tilt * .pi / 180)

        let shape = silhouette(p)
        let eyes: NSColor
        if dry {
            ctx.addPath(shape)
            ctx.setLineWidth(1)
            ctx.setLineDash(phase: 0, lengths: [1.9, 1.5])
            ctx.setStrokeColor(NSColor.secondaryLabelColor.cgColor)
            ctx.strokePath()
            ctx.setLineDash(phase: 0, lengths: [])
            eyes = .secondaryLabelColor
        } else {
            ctx.addPath(shape)
            ctx.setFillColor(head.cgColor)
            ctx.fillPath()
            eyes = eyesColour
        }

        // Two big upright capsules, set low and a little close: a kitten's.
        let eyeX: CGFloat = 3.8, eyeY: CGFloat = -1.0
        eyes.setFill()
        eyes.setStroke()
        for side in [-1.0, 1.0] as [CGFloat] {
            let e = CGPoint(x: side * eyeX + p.look.dx * 0.7, y: eyeY + p.look.dy * 0.7)
            switch p.eyes {
            case .open:
                let w = 3.7 * p.eyeScale
                let h = max(1.0, 6.3 * p.eyeScale * p.open)
                NSBezierPath(roundedRect: NSRect(x: e.x - w / 2, y: e.y - h / 2, width: w, height: h),
                             xRadius: w / 2, yRadius: min(w, h) / 2).fill()
            case .happy:
                let arc = NSBezierPath()
                arc.move(to: CGPoint(x: e.x - 2.1, y: e.y - 0.9))
                arc.curve(to: CGPoint(x: e.x + 2.1, y: e.y - 0.9),
                          controlPoint1: CGPoint(x: e.x - 1.4, y: e.y + 2.0),
                          controlPoint2: CGPoint(x: e.x + 1.4, y: e.y + 2.0))
                arc.lineWidth = 1.5
                arc.lineCapStyle = .round
                arc.stroke()
            case .closed:
                let line = NSBezierPath()
                line.move(to: CGPoint(x: e.x - 1.9, y: e.y - 1.0))
                line.line(to: CGPoint(x: e.x + 1.9, y: e.y - 1.0))
                line.lineWidth = 1.3
                line.lineCapStyle = .round
                line.stroke()
            }
        }
        ctx.restoreGState()

        if p.sleepZ {
            let z = NSAttributedString(string: "z", attributes: [
                .font: NSFont.systemFont(ofSize: 7, weight: .bold),
                .foregroundColor: NSColor.secondaryLabelColor])
            z.draw(at: CGPoint(x: c.x + 9.5, y: c.y + 5))
        }

        // Muted, or listening hands-free: a small badge at the bottom right.
        if muted || handsFree {
            let d: CGFloat = 11
            let r = NSRect(x: bounds.maxX - d - 0.5, y: bounds.midY - 11, width: d, height: d)
            let fill = muted ? NSColor.systemRed : NSColor.systemGreen
            fill.setFill()
            NSBezierPath(ovalIn: r).fill()
            NSColor.white.withAlphaComponent(0.9).setStroke()
            let ring = NSBezierPath(ovalIn: r)
            ring.lineWidth = 0.8
            ring.stroke()
            let name = muted ? "mic.slash.fill" : "waveform"
            let cfg = NSImage.SymbolConfiguration(pointSize: 6.5, weight: .bold)
                .applying(.init(paletteColors: [.white]))
            if let img = NSImage(systemSymbolName: name, accessibilityDescription: nil)?.withSymbolConfiguration(cfg) {
                let s = img.size
                img.draw(in: NSRect(x: r.midX - s.width / 2, y: r.midY - s.height / 2, width: s.width, height: s.height))
            }
        }
    }
}
