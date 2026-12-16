// Reflex: the menu-bar shell. All behaviour lives in the engine
// (`reflex serve`, a child process); this file only starts AppKit.

import AppKit

// Writing to the engine's stdin after it exited must not kill the shell.
signal(SIGPIPE, SIG_IGN)

let app = NSApplication.shared

// Hidden debug mode: render the onboarding and the pill to PNG files and
// exit. No engine, no window shown, no shortcut, no permission prompt.
if CommandLine.arguments.contains("--render-ui") {
    let code = MainActor.assumeIsolated { RenderUI.run(arguments: CommandLine.arguments) }
    exit(code)
}
let delegate = AppDelegate()
app.delegate = delegate
// A Dock icon as well as the menu-bar item. Clicking the Dock icon focuses
// the request pill (AppDelegate.applicationShouldHandleReopen).
app.setActivationPolicy(.regular)
app.run()
