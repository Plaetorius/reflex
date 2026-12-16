// The talk key as a pure model: a modifier key held alone (default Right
// Option). The view feeds it the events its NSEvent monitors see and a
// poll of the keyboard's flags while the key is held; it answers with what
// to send to the engine.
//
// Rules:
// - Down: the key's own device bit set (so Left Option is never taken for
//   Right Option). A second down while held (no release seen) is ignored.
// - Up: the bit clear on any modifier change, or the poll finding the
//   whole modifier family up (a release the monitors missed: focus moved
//   to a secure field, the event tap was paused). An up without a down is
//   ignored.
// - Cancel: another key, or a click, while held: the key was used as a
//   modifier (Option+e, Option-click). The utterance is dropped (`cancel`)
//   and the release still sends `up`, which closes the microphone; the
//   engine expects both. Key repeats after the cancel send nothing.
// - Stop: a held key is released (`up`), so the microphone never stays on.

public enum TalkEffect: Equatable, Sendable {
    case down
    case up
    case cancel
}

public struct TalkKeyModel: Equatable, Sendable {
    public let keycode: UInt16
    public let deviceMask: UInt
    public let familyMask: UInt
    public private(set) var held = false
    public private(set) var cancelled = false

    public init(keycode: UInt16) {
        self.keycode = keycode
        deviceMask = TalkKeyModel.deviceMask(keycode)
        familyMask = TalkKeyModel.familyMask(keycode)
    }

    /// A key this model can watch (a right-hand modifier or Fn).
    public var supported: Bool { deviceMask != 0 }

    /// The device-dependent flag bit of each supported key (IOKit
    /// NX_DEVICE*KEYMASK; the function flag for Fn).
    public static func deviceMask(_ keycode: UInt16) -> UInt {
        switch keycode {
        case 61: return 0x40        // right option
        case 54: return 0x10        // right command
        case 62: return 0x2000      // right control
        case 60: return 0x04        // right shift
        case 63: return 0x80_0000   // fn
        default: return 0
        }
    }

    /// The device-independent flag of the key's family (Option for Right
    /// Option, ...). When it is clear, no key of the family is down.
    public static func familyMask(_ keycode: UInt16) -> UInt {
        switch keycode {
        case 61: return 0x8_0000    // option (alternate)
        case 54: return 0x10_0000   // command
        case 62: return 0x4_0000    // control
        case 60: return 0x2_0000    // shift
        case 63: return 0x80_0000   // fn
        default: return 0
        }
    }

    /// A modifier changed (`flagsChanged`): `keycode` is the key that
    /// changed, `flags` the raw modifier flags after the change.
    public mutating func flagsChanged(keycode code: UInt16, flags: UInt) -> [TalkEffect] {
        guard supported else { return [] }
        let down = flags & deviceMask != 0
        if code == keycode {
            if down && !held {
                held = true
                cancelled = false
                return [.down]
            }
            if !down && held { return release() }
            return []
        }
        // Another modifier changed: our bit says whether we are still down
        // (catches a release whose own event was lost).
        if held && !down && flags & familyMask == 0 { return release() }
        return []
    }

    /// Another key went down (repeats included).
    public mutating func otherKeyDown() -> [TalkEffect] {
        guard held, !cancelled else { return [] }
        cancelled = true
        return [.cancel]
    }

    /// A mouse button went down: a modifier-click.
    public mutating func pointerDown() -> [TalkEffect] { otherKeyDown() }

    /// While held, the keyboard's current flags (polled): the family flag
    /// clear means the key is up even though no event said so.
    public mutating func poll(flags: UInt) -> [TalkEffect] {
        guard held, flags & familyMask == 0 else { return [] }
        return release()
    }

    /// Monitoring stops (engine gone, key changed): never leave it held.
    public mutating func stop() -> [TalkEffect] {
        held ? release() : []
    }

    private mutating func release() -> [TalkEffect] {
        held = false
        cancelled = false
        return [.up]
    }

    /// Readable names for the menu and diagnostics.
    public static func name(_ keycode: UInt16) -> String {
        switch keycode {
        case 61: return "Right Option"
        case 54: return "Right Command"
        case 62: return "Right Control"
        case 60: return "Right Shift"
        case 63: return "Fn"
        default: return "key \(keycode)"
        }
    }
}

/// Whether the talk key can be seen while another app is in front. NSEvent
/// global key monitors need Accessibility (Input Monitoring also lets key
/// events through on current macOS); without either, the key only works
/// while Reflex itself is in front, which is never the case in use.
public enum TalkKeyWatch: Equatable, Sendable {
    case everywhere
    case onlyInReflex
    case unsupportedKey

    public static func of(keycode: UInt16, accessibility: Bool, inputMonitoring: Bool) -> TalkKeyWatch {
        guard TalkKeyModel.deviceMask(keycode) != 0 else { return .unsupportedKey }
        return accessibility || inputMonitoring ? .everywhere : .onlyInReflex
    }

    /// The menu line; nil when all is well.
    public func menuLine(_ keycode: UInt16) -> String? {
        switch self {
        case .everywhere: return nil
        case .onlyInReflex:
            return "Talk key (\(TalkKeyModel.name(keycode))) needs Accessibility to work in other apps. Permissions…"
        case .unsupportedKey:
            return "Talk key \(keycode) cannot be watched; use a right-hand modifier or Fn"
        }
    }
}
