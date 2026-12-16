// Reflex: the menu-bar shell. All behaviour lives in the engine
// (`reflex serve`, a child process); this file only starts AppKit.

import AppKit

// Writing to the engine's stdin after it exited must not kill the shell.
signal(SIGPIPE, SIG_IGN)

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
// No Dock icon, no main menu: a menu-bar item only (also LSUIElement).
app.setActivationPolicy(.accessory)
app.run()
