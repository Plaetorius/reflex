// Commands as one continuous flow: a request that worked does not end
// with a "finished" line. The pill keeps what Reflex did (“switch back” →
// Back to Grok), gives a brief soft green cue, then the action stays
// readable, dimmed, for a few seconds and fades to idle. The next command
// takes over at once. Failures, questions, no speech and dry run still
// say so in text.

import CoreGraphics

public enum SuccessCue {
    /// Seconds of the green cue (glow and the cat's happy eyes).
    public static let cue: Double = 0.5
    /// The cue's peak glow: soft, below a failure's.
    public static let peak: CGFloat = 0.6
    /// Seconds the last action stays on the pill after a success.
    public static let settledFor: Double = 4
    /// How strong the settled action's text is (1: as while it ran).
    public static let settledAlpha: CGFloat = 0.55

    /// The cue's glow at `t` seconds: soft, fading out by `cue`. Reduced
    /// motion: a steady colour for the cue's time, no fade.
    public static func glow(at t: Double, reduced: Bool) -> CGFloat {
        guard t >= 0, t < cue else { return 0 }
        if reduced { return peak }
        return peak * CGFloat(1 - Motion.easeOut(t / cue))
    }
}

/// Keeps the pill's line width steady across a quick run of commands: a
/// line shown within `holdFor` seconds of the last is at least as wide as
/// the widest since the run began. After a pause the pill fits its line
/// again.
public struct WidthHold: Equatable, Sendable {
    public static let holdFor: Double = SuccessCue.settledFor + 2
    private var widest: CGFloat = 0
    private var last: Double = -.infinity

    public init() {}

    /// The width to use for a line of `natural` width shown at `now`.
    public mutating func width(_ natural: CGFloat, now: Double) -> CGFloat {
        if now - last > WidthHold.holdFor { widest = 0 }
        last = now
        widest = max(widest, natural)
        return widest
    }

    /// The pill went back to idle on its own: the run is over.
    public mutating func reset() {
        widest = 0
        last = -.infinity
    }
}
