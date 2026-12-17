// Replies, show-me mode, spoken replies and the action speed, without
// AppKit:
//
// - ReplyCard: an answer from Reflex (`reply`) shown in the pill, how long
//   it stays (12 s; never while the pointer is on it or it is being read
//   aloud) and what dismisses it (its x, Esc, the next request).
// - ReplyFit: the grown pill's size for a reply: up to three wrapped lines;
//   longer text is cut and gets "More in History".
// - ReplySpeech: when a reply is read aloud (only with "Read replies aloud"
//   on and the engine's `speak`), and the `speaking` messages around it, so
//   the engine keeps the microphone closed while Reflex talks. A talk-key
//   press stops it at once.
// - ShowMe: `annotate` / `annotate_clear`: the yarn ball rolls to an
//   element and stays there with its label and step ("1 of 3") until the
//   next one, the clear, or 20 s. It only draws: no effect sends anything.
// - SpeedMode's pace for the yarn ball, and the last mode the engine
//   reported, kept on this Mac for it.

import CoreGraphics
import Foundation
import ReflexProtocol

/// Why a reply left the pill.
public enum ReplyDismissal: Equatable, Sendable {
    /// Its x.
    case close
    case escape
    /// The talk key, a typed request, or the engine listening again.
    case nextRequest
    case timeout
    /// The engine stopped.
    case engineGone
}

public struct ReplyCard: Equatable, Sendable {
    /// Seconds a reply stays.
    public static let shownFor: Double = 12
    /// After the pointer left it or it was read out, it stays at least this
    /// much longer.
    public static let afterHold: Double = 4

    public private(set) var reply: Reply?
    public private(set) var deadline: Double = 0
    public private(set) var hovering = false
    public private(set) var speaking = false

    public init() {}

    public var isShown: Bool { reply != nil }

    /// A new reply replaces the one shown; its time starts now.
    public mutating func show(_ r: Reply, now: Double) {
        reply = r
        deadline = now + ReplyCard.shownFor
        speaking = false
    }

    /// The pointer is on the reply (someone is reading or selecting it):
    /// it does not time out meanwhile.
    public mutating func hover(_ on: Bool, now: Double) {
        guard isShown, on != hovering else { return }
        hovering = on
        if !on { deadline = max(deadline, now + ReplyCard.afterHold) }
    }

    /// It is being read aloud: it does not time out meanwhile.
    public mutating func speaking(_ on: Bool, now: Double) {
        guard isShown, on != speaking else { return }
        speaking = on
        if !on { deadline = max(deadline, now + ReplyCard.afterHold) }
    }

    /// Gone now (its x, Esc, the next request, the engine stopped). Returns
    /// the reply that was shown, nil when none.
    @discardableResult
    public mutating func dismiss(_ why: ReplyDismissal) -> Reply? {
        defer {
            reply = nil
            hovering = false
            speaking = false
        }
        return reply
    }

    /// True once, when its time ran out (it is then gone).
    public mutating func tick(now: Double) -> Bool {
        guard isShown, !hovering, !speaking, now >= deadline else { return false }
        dismiss(.timeout)
        return true
    }

    /// When to tick next; nil while nothing can time out.
    public var nextCheck: Double? { isShown && !hovering && !speaking ? deadline : nil }

    /// An engine message that starts the next request: the reply goes.
    public static func endsReply(_ m: EngineMessage) -> Bool {
        if case .status(.listening, _, _, _, _) = m { return true }
        return false
    }
}

/// The grown pill for a reply: the face at the leading edge (when shown),
/// the text wrapped to at most three lines, a small x at the top right, and
/// a "More in History" row when the text is longer than that.
public enum ReplyFit {
    public static let maxLines = 3
    /// The collapsed pill with the face: a short reply does not shrink it.
    public static let minWidth: CGFloat = PillGeometry.collapsed.width + PillGeometry.faceExtra
    public static let maxWidth: CGFloat = 440
    public static let topPad: CGFloat = 7
    public static let bottomPad: CGFloat = 7
    /// Room on the right for the x.
    public static let closeRoom: CGFloat = 34
    /// The "More in History" row under cut text.
    public static let moreRow: CGFloat = 17

    public struct Layout: Equatable, Sendable {
        public let size: CGSize
        public let textX: CGFloat
        public let textWidth: CGFloat
        /// The text's shown height (whole lines).
        public let textHeight: CGFloat
        /// More than `maxLines`: the end is cut and "More" is offered.
        public let cut: Bool
    }

    public static func textX(face: Bool) -> CGFloat { face ? Buddy.textX : PillGeometry.lineInset }

    /// `singleLine` is the text's width on one line, `lineHeight` one
    /// line's height, `height(width)` the full wrapped height in a column
    /// of `width` (the view measures; tests use a fake).
    public static func layout(singleLine: CGFloat, lineHeight: CGFloat, face: Bool,
                              height: (CGFloat) -> CGFloat) -> Layout {
        let x = textX(face: face)
        let w = min(max((x + singleLine + closeRoom).rounded(.up), minWidth), maxWidth)
        let tw = w - x - closeRoom
        let lh = max(lineHeight, 1)
        // Whole lines; a measured height a little over a line count (the
        // last line's descent) is not one more line.
        let n = max(1, Int(ceil(height(tw) / lh - 0.25)))
        let cut = n > maxLines
        let shown = CGFloat(min(n, maxLines)) * lh
        let h = max(PillGeometry.collapsed.height, (topPad + shown + bottomPad + (cut ? moreRow : 0)).rounded(.up))
        return Layout(size: CGSize(width: w, height: h), textX: x, textWidth: tw, textHeight: shown, cut: cut)
    }
}

/// What reading a reply aloud does, in order.
public enum SpeechEffect: Equatable, Sendable {
    /// To the engine (`speaking`), before the voice starts and after it ends.
    case send(ShellMessage)
    /// Start the system voice on this text (on this Mac; no network voice).
    case speak(String)
    /// Stop the voice now.
    case stop
}

public struct ReplySpeech: Equatable, Sendable {
    public private(set) var speaking = false

    public init() {}

    /// Read aloud only when the user's setting is on and the engine asked,
    /// and there is something to say.
    public static func shouldSpeak(_ r: Reply, readAloud: Bool) -> Bool {
        readAloud && r.speak && !r.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// A reply arrived. Speaking already: the old one stops and the new one
    /// is read without opening the microphone in between; a new reply that
    /// is not to be read stops the old one.
    public mutating func reply(_ r: Reply, readAloud: Bool) -> [SpeechEffect] {
        guard ReplySpeech.shouldSpeak(r, readAloud: readAloud) else { return interrupt() }
        if speaking { return [.stop, .speak(r.text)] }
        speaking = true
        // The engine hears first, so the microphone is closed before a
        // word is said.
        return [.send(.speaking(on: true)), .speak(r.text)]
    }

    /// The voice finished on its own.
    public mutating func finished() -> [SpeechEffect] {
        guard speaking else { return [] }
        speaking = false
        return [.send(.speaking(on: false))]
    }

    /// Stop now: the talk key went down, the reply was dismissed, or the
    /// setting was turned off.
    public mutating func interrupt() -> [SpeechEffect] {
        guard speaking else { return [] }
        speaking = false
        return [.stop, .send(.speaking(on: false))]
    }

    /// The engine stopped: stop the voice, nobody to tell.
    public mutating func engineGone() -> [SpeechEffect] {
        guard speaking else { return [] }
        speaking = false
        return [.stop]
    }
}

/// What show-me mode does with the yarn ball. Drawing only: there is no
/// effect that sends anything or presses anything.
public enum ShowMeEffect: Equatable, Sendable {
    /// Roll to this element and stay, with this caption ("Send · 1 of 3").
    case point(Annotation, caption: String?)
    /// Over: the ball goes back (reeled into the cat, or faded).
    case reelBack
}

public struct ShowMe: Equatable, Sendable {
    /// With no further `annotate` or `annotate_clear`, it ends after this.
    public static let holdFor: Double = 20

    public private(set) var current: Annotation?
    public private(set) var deadline: Double?

    public init() {}

    public var active: Bool { current != nil }

    public mutating func annotate(_ a: Annotation, now: Double) -> [ShowMeEffect] {
        current = a
        deadline = now + ShowMe.holdFor
        return [.point(a, caption: ShowMe.caption(a))]
    }

    public mutating func clear() -> [ShowMeEffect] {
        guard active else { return [] }
        current = nil
        deadline = nil
        return [.reelBack]
    }

    public mutating func tick(now: Double) -> [ShowMeEffect] {
        guard let deadline, now >= deadline else { return [] }
        return clear()
    }

    /// The engine's own pointer took the ball over: forget, no reel (the
    /// ball rolls on from where it is).
    public mutating func cancel() {
        current = nil
        deadline = nil
    }

    /// "1 of 3"; nil without a step, or for a single step.
    public static func stepText(step: Int?, total: Int?) -> String? {
        guard let step, let total, total > 1, (1...total).contains(step) else { return nil }
        return "\(step) of \(total)"
    }

    /// The label and the step: "Send · 1 of 3", "Send", "1 of 3", or nil.
    public static func caption(_ a: Annotation) -> String? {
        let target = PointerTarget(x: a.x, y: a.y, w: a.w, h: a.h, action: .focus, label: a.label)
        let parts = [GhostCursor.label(target), stepText(step: a.step, total: a.total)].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// The label alone, without the step: the overlay shows the step as a
    /// badge (StepBadge) when there are several.
    public static func label(_ a: Annotation) -> String? {
        GhostCursor.label(PointerTarget(x: a.x, y: a.y, w: a.w, h: a.h, action: .focus, label: a.label))
    }

    /// A menu command as the pill shows it: "View › Week", with the step
    /// when there are several ("View › Week · 2 of 3"). Text only: nothing
    /// ever points at the menu bar.
    public static func menuLine(_ m: MenuAnnotation) -> String {
        let path = m.path.joined(separator: " \u{203A} ")
        guard let step = stepText(step: m.step, total: m.total) else { return path }
        return path + " · " + step
    }

    /// Where the ball rests for an element (AppKit space): just below its
    /// frame, near its leading edge, so the element itself stays readable
    /// inside its ring; above it when there is no room below.
    public static func rest(for frame: CGRect, below room: CGFloat) -> CGPoint {
        let x = frame.minX + min(12, frame.width / 2)
        // Clear of the ring drawn 4 pt outside the element.
        let gap = Yarn.radius + 11
        let y = room >= gap + Yarn.radius ? frame.minY - gap : frame.maxY + gap
        return CGPoint(x: x, y: y)
    }
}

extension SpeedMode {
    /// The setting's names in Settings.
    public var title: String {
        switch self {
        case .deliberate: return "Deliberate"
        case .balanced: return "Balanced"
        case .fast: return "Fast"
        }
    }

    /// The line under "Action speed".
    public var detail: String {
        switch self {
        case .deliberate: return "Slower, with a pause at each step. The yarn ball rolls slower too."
        case .balanced: return "The default pace."
        case .fast: return "Shorter waits between steps. The yarn ball rolls faster too."
        }
    }

    /// The yarn ball's roll takes this times its usual time.
    public var rollScale: Double {
        switch self {
        case .deliberate: return 1.6
        case .balanced: return 1
        case .fast: return 0.65
        }
    }

    /// The last mode the engine reported (or the user chose), kept on this
    /// Mac for the yarn ball's pace; balanced when none.
    public static let storeKey = "actionSpeedMode"
    public static func stored(in defaults: UserDefaults) -> SpeedMode {
        defaults.string(forKey: storeKey).flatMap(SpeedMode.init(rawValue:)) ?? .balanced
    }
    public func store(in defaults: UserDefaults) { defaults.set(rawValue, forKey: SpeedMode.storeKey) }
}
