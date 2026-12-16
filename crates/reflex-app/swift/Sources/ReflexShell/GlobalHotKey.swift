// The command field's global shortcut, registered with the Carbon hot-key
// API (RegisterEventHotKey). It needs no Accessibility and no Input
// Monitoring: the system delivers only this one key combination to Reflex,
// never other keystrokes. The combination is taken from every app while
// Reflex runs.

import Carbon
import ReflexShellCore

final class GlobalHotKey {
    private var ref: EventHotKeyRef?
    private var handler: EventHandlerRef?
    private static let signature: OSType = 0x5246_4C58 // "RFLX"
    var onPress: () -> Void = {}
    private(set) var spec: HotKeySpec?

    /// Registers `spec`, replacing any earlier one. Returns the Carbon status
    /// (noErr, or eventHotKeyExistsErr when another app holds the keys).
    @discardableResult
    func register(_ spec: HotKeySpec) -> OSStatus {
        unregister()
        installHandler()
        let id = EventHotKeyID(signature: GlobalHotKey.signature, id: 1)
        var newRef: EventHotKeyRef?
        let status = RegisterEventHotKey(
            spec.keycode, spec.carbonModifiers, id, GetApplicationEventTarget(), 0, &newRef)
        if status == noErr {
            ref = newRef
            self.spec = spec
        }
        return status
    }

    func unregister() {
        if let ref { UnregisterEventHotKey(ref) }
        ref = nil
        spec = nil
    }

    private func installHandler() {
        guard handler == nil else { return }
        var type = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        let me = Unmanaged.passUnretained(self).toOpaque()
        InstallEventHandler(GetApplicationEventTarget(), { _, event, context in
            guard let event, let context else { return OSStatus(eventNotHandledErr) }
            var id = EventHotKeyID()
            let got = GetEventParameter(
                event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
            guard got == noErr, id.signature == GlobalHotKey.signature else {
                return OSStatus(eventNotHandledErr)
            }
            let hotKey = Unmanaged<GlobalHotKey>.fromOpaque(context).takeUnretainedValue()
            // Carbon calls this on the main thread.
            hotKey.onPress()
            return noErr
        }, 1, &type, me, &handler)
    }

    deinit {
        unregister()
        if let handler { RemoveEventHandler(handler) }
    }
}
