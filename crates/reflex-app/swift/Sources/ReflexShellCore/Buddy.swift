// Reflex's face: a small flat cat head at the pill's leading edge, one
// solid colour with two big eyes and nothing else. Every expression comes
// from the eyes (size, shape, where they look) and the ears. Pure logic,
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
    /// Calm; slow blinks; eyes glance toward a pointer nearby; an ear
    /// twitches now and then.
    case idle
    /// The talk key is held: eyes bigger, ears perked, a small bounce.
    case listening
    /// Words are arriving while listening: tiny nods.
    case hearing
    /// The engine works: eyes look up and to the side, one ear tilted.
    case thinking
    /// A question or a confirmation: head tilt, one ear down.
    case asking
    /// Done: happy closed "^ ^" eyes and blush, for a moment.
    case happy
    /// Failed: ears flattened sideways, soft eyes, briefly.
    case sorry
    /// Telling: an answer is shown. Eyes bright toward the text, ears up,
    /// a slight lean toward it.
    case telling
    /// The engine is not running: asleep (closed eyes, relaxed ears, "z").
    case asleep
}

/// How the eyes are drawn.
public enum BuddyEyes: Equatable, Sendable {
    /// Tall rounded capsules; `open` 1 is fully open, toward 0 a thin
    /// line (a blink).
    case open
    /// Upward arcs: happy.
    case happy
    /// Thin flat lines: asleep.
    case closed
}

/// One moment of the face.
public struct BuddyPose: Equatable, Sendable {
    public var eyes: BuddyEyes = .open
    /// Eye openness, 0 (a thin line) to 1.
    public var open: CGFloat = 1
    /// Eye size multiplier (bigger while listening, smaller when sorry).
    public var eyeScale: CGFloat = 1
    /// Where the eyes look, in points (small).
    public var look: CGVector = .zero
    /// Head tilt in degrees (positive: to the left).
    public var tilt: CGFloat = 0
    /// Vertical offset of the whole face, in points.
    public var bounce: CGFloat = 0
    /// "z" beside a sleeping face.
    public var sleepZ: Bool = false
    /// Ear angles in degrees: 0 upright, positive out and down (relaxed,
    /// flattened), negative forward (perked).
    public var earLeft: CGFloat = 0
    public var earRight: CGFloat = 0
    /// Ear height multiplier (perked ears stand a little taller).
    public var earPerk: CGFloat = 1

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
                                  confirm: Bool = false, reply: Bool = false, engineDown: Bool) -> BuddyExpression {
        if confirm { return .asking }
        if reply { return .telling }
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

    /// Sorry lasts a moment, happy only the success cue (SuccessCue), then
    /// the face is calm again, ready for the next command.
    public static let momentary: Double = 1.6
    public static func current(_ e: BuddyExpression, since: Double) -> BuddyExpression {
        if e == .happy { return since >= SuccessCue.cue ? .idle : e }
        return e == .sorry && since >= momentary ? .idle : e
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

    // MARK: Ear twitch

    /// An idle ear twitch: once every `twitchPeriod`, a quick flick.
    public static let twitchPeriod: Double = 6.5
    public static let twitchDuration: Double = 0.22
    /// The twitching ear's angle at `t` seconds (0 most of the time).
    public static func earTwitch(at t: Double) -> CGFloat {
        guard t >= 0 else { return 0 }
        let p = t.truncatingRemainder(dividingBy: twitchPeriod) - (twitchPeriod - twitchDuration)
        guard p >= 0 else { return 0 }
        return CGFloat(16 * sin(p / twitchDuration * .pi))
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

    /// The eyes follow Reflex's yarn ball at any distance (the cat watches
    /// its toy): a small offset toward it, smaller when it is right on the
    /// face.
    public static func watch(ball: CGPoint, face: CGPoint) -> CGVector {
        let dx = ball.x - face.x, dy = ball.y - face.y
        let d = (dx * dx + dy * dy).squareRoot()
        guard d.isFinite, d > 0.5 else { return .zero }
        let k = maxLook * min(d / glanceRange * 4, 1) / d
        return CGVector(dx: dx * k, dy: dy * k)
    }

    /// Where the eyes look: at the yarn ball while it is on screen, else a
    /// glance at the real pointer when it is near.
    public static func look(ball: CGPoint?, pointer: CGPoint, face: CGPoint) -> CGVector {
        if let ball { return watch(ball: ball, face: face) }
        return glance(pointer: pointer, face: face)
    }

    // MARK: Pose

    /// The pose of `e` at `t` seconds into it. `blink` is the eye openness
    /// from the blink clock, `glance` the pointer offset, `sinceWords` the
    /// seconds since words last arrived (for the nod). `watch`, when set,
    /// is where the yarn ball is: the eyes follow it in every awake
    /// expression. With `reduced`, a still pose: no time, blink, glance,
    /// watch, bounce or nod.
    public static func pose(_ e: BuddyExpression, t: Double, reduced: Bool, blink: CGFloat = 1,
                            glance: CGVector = .zero, sinceWords: Double? = nil,
                            watch: CGVector? = nil) -> BuddyPose {
        var p = BuddyPose()
        let time = reduced ? 0 : t
        let open = reduced ? 1 : blink
        switch e {
        case .idle:
            p.open = open
            p.look = reduced ? .zero : glance
            p.earRight = reduced ? 0 : earTwitch(at: time)
        case .listening, .hearing:
            p.eyeScale = 1.15
            p.open = open
            p.earLeft = -8
            p.earRight = -8
            p.earPerk = 1.15
            // A small bounce with the glow's breath (same period).
            p.bounce = reduced ? 0 : CGFloat(0.6 * sin(time * 2 * .pi / 1.2))
            if e == .hearing, !reduced, let w = sinceWords, w >= 0, w < nodDuration {
                // A tiny nod: down and back.
                p.bounce -= CGFloat(1.2 * sin(w / nodDuration * .pi))
                p.look = CGVector(dx: 0, dy: -0.5)
            }
        case .thinking:
            p.open = open
            // Up, and from side to side, slowly; one ear tilted.
            let side = reduced ? 0.6 : CGFloat(sin(time * 2 * .pi / 1.8))
            p.look = CGVector(dx: maxLook * side, dy: 1.2)
            p.earRight = 22
        case .telling:
            p.open = open
            p.eyeScale = 1.08
            p.look = CGVector(dx: reduced ? 0.9 : maxLook * 0.8, dy: 0.3)
            p.tilt = -4
            p.earLeft = -4
            p.earRight = -4
            p.earPerk = 1.06
            // A small "talking" bob for the first moment.
            p.bounce = reduced ? 0 : CGFloat(0.5 * sin(min(time, 1.2) * 2 * .pi / 0.4))
        case .asking:
            p.open = open
            p.tilt = 12
            p.look = CGVector(dx: 0.5, dy: 0.6)
            p.earLeft = 40
        case .happy:
            p.eyes = .happy
            // A little hop as it arrives.
            p.bounce = reduced ? 0 : CGFloat(1.2 * max(0, sin(min(time, 0.3) / 0.3 * .pi)))
        case .sorry:
            p.open = open
            p.eyeScale = 0.8
            p.look = CGVector(dx: 0, dy: -1.2)
            p.tilt = reduced ? 0 : -5
            p.earLeft = 32
            p.earRight = 32
        case .asleep:
            p.eyes = .closed
            p.sleepZ = true
            p.earLeft = 20
            p.earRight = 20
            p.bounce = reduced ? 0 : CGFloat(0.4 * sin(time * 2 * .pi / 3.5))
        }
        if let watch, !reduced, e != .asleep {
            p.look = watch
            // Ears forward at its toy when nothing else holds them.
            if e == .idle {
                p.earLeft = min(p.earLeft, -6)
                p.earRight = min(p.earRight, -6)
            }
        }
        return p
    }
    public static let nodDuration: Double = 0.28
}
