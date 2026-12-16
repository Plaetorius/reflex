// The shell's motion, without AppKit: spring settings and their settle
// time, the appear origin, the failure shake, the listening glow and the
// working shimmer, the confirm countdown's tint, how new words fade in, and
// whether motion is reduced. Every animation is visual only and never
// delays input or text: text is set first, then animated.

import CoreGraphics
import Foundation
import ReflexProtocol

public enum Motion {
    /// A damped spring (CASpringAnimation's parameters).
    public struct Spring: Equatable, Sendable {
        public let mass: Double
        public let stiffness: Double
        public let damping: Double

        public init(mass: Double, stiffness: Double, damping: Double) {
            self.mass = mass
            self.stiffness = stiffness
            self.damping = damping
        }

        /// Damping ratio: below 1 it overshoots a little.
        public var dampingRatio: Double { damping / (2 * (stiffness * mass).squareRoot()) }

        /// Time until it stays within 2% of the end (the envelope of an
        /// underdamped spring, e^(-ζωt) = 0.02).
        public var settleTime: Double {
            let omega = (stiffness / mass).squareRoot()
            return log(50) / (min(dampingRatio, 1) * omega)
        }
    }

    /// The pill and the confirm prompt coming in: quick,
    /// with a hint of overshoot.
    public static let appear = Spring(mass: 1, stiffness: 520, damping: 34)
    /// The success check popping in.
    public static let pop = Spring(mass: 1, stiffness: 600, damping: 30)

    /// The longest any one-shot animation may run.
    public static let maxDuration: Double = 0.35
    /// The scale the pill and prompts start from.
    public static let appearScale: CGFloat = 0.9
    /// Fades in and out.
    public static let fadeIn: Double = 0.14
    public static let fadeOut: Double = 0.18

    /// A spring's run time, capped to `maxDuration` (the tail is too small
    /// to see).
    public static func duration(_ s: Spring) -> Double { min(s.settleTime, maxDuration) }

    /// Where a view scales up from: the cursor (or the hotkey's spot) as a
    /// point inside `frame`, in the frame's own coordinates, kept inside it.
    public static func scaleOrigin(cursor: CGPoint, frame: CGRect) -> CGPoint {
        CGPoint(x: min(max(cursor.x - frame.minX, 0), frame.width),
                y: min(max(cursor.y - frame.minY, 0), frame.height))
    }

    /// The failure shake: horizontal offsets, evenly spaced in time over
    /// `shakeDuration`, dying out and ending at rest.
    public static func shakeOffsets(amplitude: CGFloat = 6, swings: Int = 3) -> [CGFloat] {
        var out: [CGFloat] = [0]
        for i in 0..<swings {
            let a = amplitude * CGFloat(swings - i) / CGFloat(swings)
            out += [-a, a]
        }
        return out + [0]
    }
    public static let shakeDuration: Double = 0.32

    /// The listening glow's strength at `t` seconds: a soft breath of
    /// period 1.2 s between 0.45 and 1. Steady when motion is reduced.
    public static func glow(at t: Double, reduced: Bool) -> CGFloat {
        if reduced { return 0.8 }
        return CGFloat(0.45 + 0.55 * (1 - cos(t * 2 * .pi / 1.2)) / 2)
    }

    /// The working shimmer: where its bright band is at `t` seconds, from
    /// -0.3 to 1.3 of the pill's width (it enters and leaves off the
    /// edges), once every `shimmerPeriod`.
    public static let shimmerPeriod: Double = 1.4
    public static func shimmer(at t: Double) -> CGFloat {
        let p = t.truncatingRemainder(dividingBy: shimmerPeriod) / shimmerPeriod
        return CGFloat(-0.3 + 1.6 * easeInOut(p))
    }

    /// How the success glow fades: full at 0, gone at `settleGlow`.
    public static let settleGlow: Double = 0.35
    public static func settle(at t: Double) -> CGFloat {
        guard t < settleGlow else { return 0 }
        return CGFloat(1 - easeOut(max(t, 0) / settleGlow))
    }

    public static func easeOut(_ t: Double) -> Double {
        let c = min(max(t, 0), 1)
        return 1 - pow(1 - c, 3)
    }

    public static func easeInOut(_ t: Double) -> Double {
        let c = min(max(t, 0), 1)
        return c < 0.5 ? 4 * c * c * c : 1 - pow(-2 * c + 2, 3) / 2
    }
}

/// The confirm countdown's colour: calm, then a warning near the end.
public enum CountdownTint: Equatable, Sendable {
    case calm, warning

    /// `remaining` is the fraction left (1 at the start).
    public static func of(remaining: Double) -> CountdownTint { remaining <= 0.25 ? .warning : .calm }
}

/// New words flowing in: the part of a live transcript that is new fades
/// up from faint. The text is always set at once; only its alpha moves.
public enum WordFlow {
    public static let duration: Double = 0.18
    public static let startAlpha: CGFloat = 0.25

    /// Where the new words start in `current` (a UTF-16 offset), from the
    /// start of the word that changed; nil when nothing is new.
    public static func newTextStart(previous: String, current: String) -> Int? {
        let a = Array(previous.utf16), b = Array(current.utf16)
        var i = 0
        while i < a.count, i < b.count, a[i] == b[i] { i += 1 }
        // A word that grew ("no" -> "notes") flows in whole.
        let space = UInt16(UInt8(ascii: " "))
        if i < b.count, b[i] != space {
            while i > 0, b[i - 1] != space { i -= 1 }
        }
        return i < b.count ? i : nil
    }

    /// The new words' alpha `t` seconds after they arrived.
    public static func alpha(at t: Double) -> CGFloat {
        startAlpha + (1 - startAlpha) * CGFloat(Motion.easeOut(t / duration))
    }
}

/// The Swift-side preferences (UserDefaults; the engine does not know
/// them).
public struct MotionPrefs: Equatable, Sendable {
    public static let showCursorKey = "showGhostCursor"
    public static let reduceAnimationsKey = "reduceAnimations"
    public static let showFaceKey = "showReflexFace"
    public static let readAloudKey = "readRepliesAloud"

    /// Show Reflex's yarn ball where it acts (on unless turned off). The
    /// stored key keeps its old name.
    public var showCursor: Bool
    /// Reduce animations (off unless turned on).
    public var reduceAnimations: Bool
    /// Show Reflex's face in the pill (on unless turned off).
    public var showFace: Bool
    /// Read replies aloud with this Mac's own voice (off unless turned on;
    /// only replies the engine marks `speak`).
    public var readAloud: Bool

    public init(showCursor: Bool = true, reduceAnimations: Bool = false, showFace: Bool = true,
                readAloud: Bool = false) {
        self.showCursor = showCursor
        self.reduceAnimations = reduceAnimations
        self.showFace = showFace
        self.readAloud = readAloud
    }

    public init(defaults: UserDefaults) {
        showCursor = defaults.object(forKey: MotionPrefs.showCursorKey) as? Bool ?? true
        reduceAnimations = defaults.object(forKey: MotionPrefs.reduceAnimationsKey) as? Bool ?? false
        showFace = defaults.object(forKey: MotionPrefs.showFaceKey) as? Bool ?? true
        readAloud = defaults.object(forKey: MotionPrefs.readAloudKey) as? Bool ?? false
    }

    public func save(to defaults: UserDefaults) {
        defaults.set(showCursor, forKey: MotionPrefs.showCursorKey)
        defaults.set(reduceAnimations, forKey: MotionPrefs.reduceAnimationsKey)
        defaults.set(showFace, forKey: MotionPrefs.showFaceKey)
        defaults.set(readAloud, forKey: MotionPrefs.readAloudKey)
    }

    /// What to tell the engine for the yarn-ball toggle: it reads no target
    /// frames when it is off. Sent at startup and whenever it changes.
    public var engineSetting: SettingChange { .showCursor(showCursor) }

    /// The change to send when the preferences went from `old` to this;
    /// nil when the yarn-ball toggle did not change.
    public func engineChange(from old: MotionPrefs) -> SettingChange? {
        old.showCursor == showCursor ? nil : engineSetting
    }

    /// Motion is reduced by this setting or by the system's Reduce Motion.
    public func reduced(systemReduceMotion: Bool) -> Bool { reduceAnimations || systemReduceMotion }
}
