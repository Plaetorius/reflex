// The command field's global shortcut as the Carbon hot-key API wants it.
// Pure: the registration itself lives in ReflexShell (GlobalHotKey).

import ReflexProtocol

/// A key code plus Carbon modifier flags, and how to show it.
public struct HotKeySpec: Equatable, Sendable {
    public let keycode: UInt32
    public let carbonModifiers: UInt32
    public let display: String

    // Carbon's modifier bits (Events.h: cmdKey, shiftKey, optionKey,
    // controlKey), repeated here so this module needs no Carbon import.
    public static let command: UInt32 = 0x0100
    public static let shift: UInt32 = 0x0200
    public static let option: UInt32 = 0x0800
    public static let control: UInt32 = 0x1000

    /// Option+Space. On a stock macOS no system shortcut uses it (Spotlight
    /// is Command+Space, input sources are Control+Space and
    /// Control+Option+Space, the Finder search window is
    /// Command+Option+Space). While Reflex runs, Option+Space no longer types
    /// a non-breaking space.
    public static let defaultKey = CommandKey(name: "option+space", keycode: 49, modifiers: ["option"])
    public static let `default` = HotKeySpec(defaultKey)!

    /// Nil when the key has no modifier (a bare key would be taken from
    /// every app) or names a modifier this shell does not know.
    public init?(_ key: CommandKey) {
        var flags: UInt32 = 0
        for m in key.modifiers {
            switch m.lowercased() {
            case "command", "cmd": flags |= HotKeySpec.command
            case "option", "alt": flags |= HotKeySpec.option
            case "control", "ctrl": flags |= HotKeySpec.control
            case "shift": flags |= HotKeySpec.shift
            default: return nil
            }
        }
        guard flags != 0 else { return nil }
        keycode = UInt32(key.keycode)
        carbonModifiers = flags
        if let name = HotKeySpec.keyName(key.keycode) {
            var s = ""
            // The order macOS menus use.
            if flags & HotKeySpec.control != 0 { s += "⌃" }
            if flags & HotKeySpec.option != 0 { s += "⌥" }
            if flags & HotKeySpec.shift != 0 { s += "⇧" }
            if flags & HotKeySpec.command != 0 { s += "⌘" }
            display = s + name
        } else {
            display = key.name
        }
    }

    static func keyName(_ keycode: UInt16) -> String? {
        switch keycode {
        case 49: return "Space"
        case 36: return "Return"
        case 48: return "Tab"
        default: return nil
        }
    }
}
