// The talk key: a modifier key held alone (default Right Option). Watched
// with NSEvent monitors, which only listen: the key still reaches the system
// as an ordinary modifier press. Seeing keys while another app is in front
// needs Accessibility for Reflex.app.

import AppKit

final class TalkKeyMonitor {
    private let keycode: UInt16
    private let mask: UInt
    private var held = false
    private var cancelled = false
    private var monitors: [Any] = []
    var onDown: () -> Void = {}
    var onUp: () -> Void = {}
    var onCancel: () -> Void = {}

    init(keycode: UInt16) {
        self.keycode = keycode
        self.mask = TalkKeyMonitor.deviceMask(keycode)
    }

    /// The device-dependent flag bit of each supported key (IOKit
    /// NX_DEVICE*KEYMASK; the function flag for Fn), so the left-hand copy
    /// of the same modifier is not mistaken for it.
    static func deviceMask(_ keycode: UInt16) -> UInt {
        switch keycode {
        case 61: return 0x40        // right option
        case 54: return 0x10        // right command
        case 62: return 0x2000      // right control
        case 60: return 0x04        // right shift
        case 63: return 0x80_0000   // fn
        default: return 0
        }
    }

    func start() {
        let events: NSEvent.EventTypeMask = [.flagsChanged, .keyDown]
        if let g = NSEvent.addGlobalMonitorForEvents(matching: events, handler: { [weak self] e in
            self?.handle(e)
        }) {
            monitors.append(g)
        }
        if let l = NSEvent.addLocalMonitorForEvents(matching: events, handler: { [weak self] e in
            self?.handle(e)
            return e
        }) {
            monitors.append(l)
        }
    }

    func stop() {
        monitors.forEach { NSEvent.removeMonitor($0) }
        monitors.removeAll()
        held = false
    }

    private func handle(_ e: NSEvent) {
        switch e.type {
        case .flagsChanged where e.keyCode == keycode && mask != 0:
            let down = (e.modifierFlags.rawValue & mask) != 0
            if down && !held {
                held = true
                cancelled = false
                onDown()
            } else if !down && held {
                // Sent after a cancel too: it closes the microphone; the
                // engine already dropped the utterance.
                held = false
                onUp()
            }
        case .keyDown where held && !cancelled:
            // Another key while held: it was a shortcut (Option+e, ...).
            cancelled = true
            onCancel()
        default:
            break
        }
    }
}
