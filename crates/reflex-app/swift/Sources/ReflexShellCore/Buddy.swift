// Reflex's face: a small round buddy at the pill's leading edge. Pure logic,
// without AppKit: which expression a state shows, when it blinks, where
// its eyes glance, and the pose (eyes, brows, mouth, tilt, bounce) at a
// moment. The view (ReflexShell's BuddyView) only draws a pose.
//
// The face is decoration: it never delays text or input (the text is set
// first, as for every animation), and with motion reduced it shows a still
// expression: no blink, no glance, no bounce, no nod.

import CoreGraphics
import Foundation

/// What the face shows.
public enum BuddyExpression: Equatable, Sendable {
    /// Calm; blinks; eyes glance toward a pointer nearby.
    case idle
    /// The talk key is held: eyes wide, a small bounce with the glow.
    case listening
    /// Words are arriving while listening: tiny nods.
    case hearing
    /// The engine works: eyes look up and from side to side.
    case thinking
    /// A question or a confirmation: head tilt, a raised brow.
    case asking
    /// Done: a happy squint and a smile, for a moment.
    case happy
    /// Failed: a brief, soft apologetic look.
    case sorry
    /// The engine is not running: asleep until restarted.
    case asleep
}

/// How the eyes are drawn.
public enum BuddyEyes: Equatable, Sendable {
    /// Open dots; `open` 1 is fully open, 0 shut (a blink).
    case dots
    /// Upward arcs (^ ^): a happy squint.
    case happy
    /// Downward arcs: closed, asleep.
    case closed
}

/// One moment of the face.
public struct BuddyPose: Equatable, Sendable {
    public var eyes: BuddyEyes = .dots
    /// Eye openness, 0 (shut) to 1.
    public var open: CGFloat = 1
    /// Eye size multiplier (wide while listening).
    public var eyeScale: CGFloat = 1
    /// Where the eyes look, in points (small).
    public var look: CGVector = .zero
    /// Mouth curve: positive smiles, negative frowns, 0 flat.
    public var smile: CGFloat = 0.5
    /// An open mouth ("o"), 0 to 1, instead of a curve when above 0.
    public var mouthOpen: CGFloat = 0
    /// Brows: 0 none; asking raises one; sorry slants both.
    public var brows: Brows = .none
    /// Head tilt in degrees (positive: to the left).
    public var tilt: CGFloat = 0
    /// Vertical offset of the whole face, in points.
    public var bounce: CGFloat = 0
    /// Little blush under the eyes (happy).
    public var blush: CGFloat = 0
    /// "z" beside a sleeping face.
    public var sleepZ: Bool = false

    public enum Brows: Equatable, Sendable { case none, question, apologetic }

    public init() {}
}

public enum Buddy {
    /// The face's diameter and its slot at the pill's leading edge (fixed,
    /// so the text never moves when the expression changes).
    public static let diameter: CGFloat = 20
    public static let leading: CGFloat = 6
    /// Where text starts in the pill while the face is shown.
    public static let textX: CGFloat = leading + diameter + 7

    /// The expression for the pill's state. `lineStyle` is the shown line's
    /// (nil: none); `words` whether a listening line carries live words;
    /// `question` whether the line asks something; `confirm` a prompt is
    /// open above the pill.
    public static func expression(lineStyle: LineStyle?, words: Bool = false, question: Bool = false,
                                  confirm: Bool = false, engineDown: Bool) -> BuddyExpression {
        if confirm { return .asking }
        switch lineStyle {
        case .listening?: return words ? .hearing : .listening
        case .progress?: return .thinking
        case .success?: return .happy
        case .failure?: return .sorry
        case .normal?, .subtle?: if question { return .asking }
        case nil: break
        }
        return engineDown ? .asleep : .idle
    }

    /// A line that asks something ("Several apps match: which one?").
    public static func isQuestion(_ text: String) -> Bool {
        text.trimmingCharacters(in: .whitespaces).hasSuffix("?")
    }

    /// Happy and sorry last a moment, then the face is calm again.
    public static let momentary: Double = 1.6
    public static func current(_ e: BuddyExpression, since: Double) -> BuddyExpression {
        (e == .happy || e == .sorry) && since >= momentary ? .idle : e
    }

    // MARK: Blink

    /// Seconds to the next blink: 2.5 to 5.5 s, from `random` in 0..<1.
    public static func blinkInterval(random: Double) -> Double { 2.5 + 3 * min(max(random, 0), 1) }
    public static let blinkDuration: Double = 0.16

    /// Eye openness `t` seconds into a blink: shut at the middle.
    public static func blinkOpen(at t: Double) -> CGFloat {
        guard t >= 0, t < blinkDuration else { return 1 }
        let p = t / blinkDuration
        return CGFloat(abs(1 - 2 * p))
    }

    // MARK: Glance

    /// How far the eyes may move, in points.
    public static let maxLook: CGFloat = 1.4
    /// A pointer closer than this (points from the face) draws a glance.
    public static let glanceRange: CGFloat = 160

    /// A small eye offset toward a pointer nearby; none when far.
    public static func glance(pointer: CGPoint, face: CGPoint) -> CGVector {
        let dx = pointer.x - face.x, dy = pointer.y - face.y
        let d = (dx * dx + dy * dy).squareRoot()
        guard d > diameter / 2, d < glanceRange else { return .zero }
        let k = maxLook / d
        return CGVector(dx: dx * k, dy: dy * k)
    }

    // MARK: Pose

    /// The pose of `e` at `t` seconds into it. `blink` is the eye openness
    /// from the blink clock, `glance` the pointer offset, `sinceWords` the
    /// seconds since words last arrived (for the nod). With `reduced`, a
    /// still pose: no time, blink, glance, bounce or nod.
    public static func pose(_ e: BuddyExpression, t: Double, reduced: Bool, blink: CGFloat = 1,
                            glance: CGVector = .zero, sinceWords: Double? = nil) -> BuddyPose {
        var p = BuddyPose()
        let time = reduced ? 0 : t
        let open = reduced ? 1 : blink
        switch e {
        case .idle:
            p.open = open
            p.look = reduced ? .zero : glance
            p.smile = 0.5
            p.blush = 0.4
        case .listening, .hearing:
            p.eyeScale = 1.25
            p.open = open
            p.smile = 0
            p.mouthOpen = 0.45
            // A small bounce with the glow's breath (same period).
            p.bounce = reduced ? 0 : CGFloat(0.6 * sin(time * 2 * .pi / 1.2))
            if e == .hearing, !reduced, let w = sinceWords, w >= 0, w < nodDuration {
                // A tiny nod: down and back.
                p.bounce -= CGFloat(1.2 * sin(w / nodDuration * .pi))
                p.look = CGVector(dx: 0, dy: -0.5)
            }
        case .thinking:
            p.open = open
            p.smile = 0.1
            // Up, and from side to side, slowly.
            let side = reduced ? 0.6 : CGFloat(sin(time * 2 * .pi / 1.8))
            p.look = CGVector(dx: maxLook * side, dy: 1.0)
        case .asking:
            p.open = open
            p.tilt = 12
            p.brows = .question
            p.smile = 0
            p.mouthOpen = 0.3
            p.look = CGVector(dx: 0.4, dy: 0.5)
        case .happy:
            p.eyes = .happy
            p.smile = 1
            p.blush = 1
            // A little hop as it arrives.
            p.bounce = reduced ? 0 : CGFloat(1.2 * max(0, sin(min(time, 0.3) / 0.3 * .pi)))
        case .sorry:
            p.open = 0.85
            p.brows = .apologetic
            p.smile = -0.35
            p.look = CGVector(dx: 0, dy: -0.6)
            p.tilt = reduced ? 0 : -6
        case .asleep:
            p.eyes = .closed
            p.smile = 0.15
            p.sleepZ = true
            p.bounce = reduced ? 0 : CGFloat(0.4 * sin(time * 2 * .pi / 3.5))
        }
        return p
    }
    public static let nodDuration: Double = 0.28
}
