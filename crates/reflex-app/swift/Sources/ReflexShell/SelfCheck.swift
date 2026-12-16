// A debug launch mode that reads the command panel's state back, for
// checking without seeing the screen: REFLEX_SHELL_SELF_CHECK=1.
//
// It starts no engine and sends nothing to any process or app: the panel's
// send is replaced by a recorder. It shows the panel, prints whether it is
// visible and key and whether the field has focus, submits a line through
// the real close → resign key → send path, and prints the panel's state at
// the moment of the send. The system's front app is read before, during and
// after with `lsappinfo front`, each time from a fresh process. Then the
// shell quits. Output is one `selfcheck:` line per fact on stdout.

import AppKit
import ReflexProtocol
import ReflexShellCore

enum SelfCheck {
    private static var value: String? { ProcessInfo.processInfo.environment["REFLEX_SHELL_SELF_CHECK"] }
    /// `1`: no engine. `engine`: the engine starts too and only its hello
    /// is waited for (start-up without speech or microphone).
    static var enabled: Bool { value == "1" || value == "engine" }
    static var withEngine: Bool { value == "engine" }

    static func say(_ key: String, _ value: Any) {
        print("selfcheck: \(key)=\(value)")
        fflush(stdout)
    }

    /// The front app's ASN, from a fresh `lsappinfo` process.
    static func front() -> String {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/lsappinfo")
        p.arguments = ["front"]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return "error" }
        p.waitUntilExit()
        let data = out.fileHandleForReading.readDataToEndOfFile()
        return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The display name of an ASN, from a fresh `lsappinfo` process.
    static func frontName(_ asn: String) -> String {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/lsappinfo")
        p.arguments = ["info", "-only", "name", asn]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return "error" }
        p.waitUntilExit()
        let data = out.fileHandleForReading.readDataToEndOfFile()
        return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func run(panel: TypePanel, shortcut: HotKeySpec?, withEngine: Bool,
                    engineUp: @escaping () -> Bool, menuLines: @escaping () -> [String]) {
        var sent: [(ShellMessage, Bool, Bool)] = []
        panel.send = { m in sent.append((m, panel.isVisible, panel.isKey)) }
        panel.onRestart = { say("restart_pressed", true) }
        say("shortcut_registered", shortcut?.display ?? "no")
        let before = front()
        say("front_before", before)
        say("front_before_name", frontName(before))
        say("reflex_active_before", NSApp.isActive)

        func after(_ s: Double, _ f: @escaping () -> Void) {
            DispatchQueue.main.asyncAfter(deadline: .now() + s, execute: f)
        }
        func waitForEngine(_ tries: Int, _ then: @escaping () -> Void) {
            if !withEngine || engineUp() || tries == 0 { return then() }
            after(0.2) { waitForEngine(tries - 1, then) }
        }

        // 0. Start-up settles (and, with the engine, its hello arrives).
        func start() {
            if withEngine {
                say("engine_up", engineUp())
                for line in menuLines() { say("menu", line) }
            }
            say("reflex_active_settled", NSApp.isActive)
            engineDown()
        }

        // 1. Engine down: the field opens, says so, and sends nothing.
        func engineDown() {
            panel.setEngineUp(false)
            panel.toggle()
            after(0.4) {
                say("down_key", panel.isKey)
                say("down_reflex_active", NSApp.isActive)
                say("down_visible", panel.isVisible)
                say("down_engine_down_shown", panel.engineDownShown)
                panel.setTextForSelfCheck("self check")
                panel.submitForSelfCheck()
                say("down_sent_count", sent.count)
                say("down_still_open", panel.isVisible)
                panel.toggle()
                say("down_closed_by_toggle", !panel.isVisible)
                submitLine()
            }
        }

        // 2. Engine up (simulated unless the engine runs): open, type,
        // submit. The recorder takes the line; the engine never sees it.
        func submitLine() {
            panel.setEngineUp(true)
            panel.toggle()
            after(0.4) {
                say("visible", panel.isVisible)
                say("key", panel.isKey)
                say("field_focused", panel.fieldHasFocus)
                say("reflex_active", NSApp.isActive)
                say("frame", NSStringFromRect(panel.frame))
                let during = front()
                say("front_during", during)
                panel.setTextForSelfCheck("self check")
                panel.submitForSelfCheck()
                for (m, visible, key) in sent {
                    say("sent", m.encoded())
                    say("at_send_visible", visible)
                    say("at_send_key", key)
                }
                after(0.3) { history(during) }
            }
        }

        // 3. History: reopen, Up recalls the line, close again.
        func history(_ during: String) {
            let afterFront = front()
            say("front_after", afterFront)
            panel.toggle()
            panel.upForSelfCheck()
            say("history_up", panel.fieldText)
            panel.toggle()
            say("closed", !panel.isVisible && !panel.isKey)
            say("reflex_active_after", NSApp.isActive)
            say("front_unchanged", before == during && during == afterFront)
            NSApp.terminate(nil)
        }

        after(0.6) { waitForEngine(75, start) }
    }
}
