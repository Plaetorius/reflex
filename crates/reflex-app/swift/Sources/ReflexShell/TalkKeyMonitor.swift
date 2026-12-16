// The talk key: a modifier key held alone (default Right Option). Watched
// with NSEvent monitors, which only listen: the key still reaches the system
// as an ordinary modifier press. The global monitor sees the key while
// another app is in front only when Reflex.app has Accessibility (or Input
// Monitoring); the local one covers Reflex's own windows. The rules (right
// versus left by the device bit, used with another key or a click = cancel,
// repeats ignored, never left held) are in TalkKeyModel (ReflexShellCore).
//
// A release the monitors miss (focus moved into a secure text field, which
// hides key events from monitors) is caught by polling the keyboard's
// modifier state every 0.2 s while the key is held.

import AppKit
import CoreGraphics
import ReflexShellCore

final class TalkKeyMonitor {
    private var model: TalkKeyModel
    private var monitors: [Any] = []
    private var poll: Timer?
    var onDown: () -> Void = {}
    var onUp: () -> Void = {}
    var onCancel: () -> Void = {}

    init(keycode: UInt16) {
        model = TalkKeyModel(keycode: keycode)
    }

    var keycode: UInt16 { model.keycode }

    func start() {
        guard model.supported else { return }
        let keys: NSEvent.EventTypeMask = [.flagsChanged, .keyDown]
        let clicks: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        if let g = NSEvent.addGlobalMonitorForEvents(matching: keys.union(clicks), handler: { [weak self] e in
            self?.handle(e)
        }) {
            monitors.append(g)
        }
        if let l = NSEvent.addLocalMonitorForEvents(matching: keys.union(clicks), handler: { [weak self] e in
            self?.handle(e)
            return e
        }) {
            monitors.append(l)
        }
    }

    func stop() {
        monitors.forEach { NSEvent.removeMonitor($0) }
        monitors.removeAll()
        apply(model.stop())
    }

    private func handle(_ e: NSEvent) {
        switch e.type {
        case .flagsChanged:
            apply(model.flagsChanged(keycode: e.keyCode, flags: UInt(e.modifierFlags.rawValue)))
        case .keyDown:
            apply(model.otherKeyDown())
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            apply(model.pointerDown())
        default:
            break
        }
    }

    private func apply(_ effects: [TalkEffect]) {
        for e in effects {
            switch e {
            case .down: onDown()
            case .up: onUp()
            case .cancel: onCancel()
            }
        }
        if model.held {
            if poll == nil {
                poll = Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { [weak self] _ in
                    guard let self else { return }
                    let flags = UInt(CGEventSource.flagsState(.combinedSessionState).rawValue)
                    self.apply(self.model.poll(flags: flags))
                }
            }
        } else {
            poll?.invalidate()
            poll = nil
        }
    }
}
