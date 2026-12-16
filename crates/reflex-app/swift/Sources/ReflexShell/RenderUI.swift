// `ReflexShell --render-ui <dir> [--icon <icns>]`: renders the onboarding
// (every step, dark and light, with no permission granted and with all
// granted) and the request pill (collapsed, expanded with text, every
// line a request shows in it, on hover; dark and light) to PNG files in <dir>, then
// exits. For checking the look without a screen.
//
// It starts no engine, shows no window, registers no shortcut, and asks for
// no permission: the permission states are fakes. Glass and vibrancy do not
// render offscreen, so the renders use a representative solid background
// in their place.

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

private final class FakePermissions: PermissionSystem {
    let granted: Bool
    init(granted: Bool) { self.granted = granted }
    func state(_ p: Permission) -> PermissionState { granted ? .granted : .notGranted }
    func prompt(_ p: Permission) {}
    func openSettings(_ p: Permission) {}
}

@MainActor
enum RenderUI {
    static func run(arguments: [String]) -> Int32 {
        guard let i = arguments.firstIndex(of: "--render-ui"), i + 1 < arguments.count else {
            FileHandle.standardError.write(Data("usage: ReflexShell --render-ui <dir> [--icon <icns>]\n".utf8))
            return 2
        }
        let dir = URL(fileURLWithPath: arguments[i + 1], isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var icon = NSApp.applicationIconImage
        if let j = arguments.firstIndex(of: "--icon"), j + 1 < arguments.count,
           let img = NSImage(contentsOfFile: arguments[j + 1]) {
            icon = img
        }
        var written = 0
        for scheme in [ColorScheme.dark, .light] {
            let schemeName = scheme == .dark ? "dark" : "light"
            for granted in [false, true] {
                for step in OnboardingStep.allCases {
                    let center = PermissionCenter(system: FakePermissions(granted: granted))
                    let model = OnboardingModel(center: center,
                                                flow: OnboardingFlow(savedStep: step.rawValue, completed: false))
                    if step == .tryIt && granted {
                        model.result = "Dry run: would open Calendar. Turn on Real input in the menu to act."
                    }
                    let view = OnboardingView(model: model, icon: icon, solidBackground: true)
                        .environment(\.colorScheme, scheme)
                    let name = "onboarding-\(step.rawValue)-\(step)-\(granted ? "granted" : "none")-\(schemeName).png"
                    if write(swiftUI: view, to: dir.appendingPathComponent(name)) { written += 1 }
                }
            }
            let appearance = NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)!
            typealias Confirm = (question: String, detail: String, ring: CGFloat)
            typealias Parts = [(text: String, corrected: Bool)]
            func line(_ t: String, _ st: LineStyle = .normal) -> DisplayLine { DisplayLine(text: t, style: st, hideAfter: nil) }
            let pills: [(String, Bool, String, DisplayLine?, Bool, Mode, Confirm?)] = [
                ("idle", false, "", nil, false, .real, nil),
                ("hover", false, "", nil, true, .real, nil),
                ("dry-run", false, "", nil, false, .dryRun, nil),
                ("dry-run-hover", false, "", nil, true, .dryRun, nil),
                ("expanded-text", true, "open calendar", nil, false, .real, nil),
                ("expanded-dry-run", true, "", nil, false, .dryRun, nil),
                ("result-dry-run", false, "", line("Dry run: would open Calendar. Turn on Real input in the menu to act.", .success),
                 false, .dryRun, nil),
                ("real-on", false, "", line("Real input ON. Esc Esc stops."), false, .real, nil),
                ("thinking", false, "", line("Thinking…", .progress), false, .real, nil),
                ("looking", false, "", line("Looking for obsidian…", .progress), false, .real, nil),
                ("still-working", false, "", line(RequestDisplay.stillWorking, .progress), false, .real, nil),
                ("done", false, "", line("Done in 12 ms", .success), false, .real, nil),
                ("learned", false, "", line("Learned: \u{201C}open my notes\u{201D}", .subtle), false, .real, nil),
                ("failed", false, "", line("No match for \u{201C}open flurb\u{201D}", .failure), false, .real, nil),
                ("confirm-attached", false, "", nil, false, .real,
                 ("Did you mean: open Obsidian?", "Return or say yes · Esc or say no", 0.7)),
                ("confirm-reasons", false, "", nil, false, .real,
                 ("Quit Safari?", "Asks because: closes windows", 0.2)),
                ("listening", false, "", line(RequestDisplay.listeningText, .listening), false, .real, nil),
                ("listening-partial", false, "", line("open my notes in", .listening), false, .real, nil),
                ("heard", false, "", line(RequestDisplay.heardPrefix + "open my notes in Obsidian"), false, .real, nil),
                ("speech-loading", false, "", line(RequestDisplay.speechLoadingText, .progress), false, .real, nil),
                ("confirm-long", false, "", nil, false, .real,
                 ("Send the message \u{201C}Running ten minutes late, start without me and I will catch up\u{201D} to Alex in Messages?",
                  ConfirmPrompt.detail(["declared:send", "irreversible", "contacts a person", "first time for this app"]), 0.9)),
                ("mic-permission", false, "", DisplayLine(text: "Failed: no microphone permission for Reflex", style: .failure,
                                                          hideAfter: nil, action: .openMicrophoneSettings),
                 false, .real, nil),
            ]
            // Everything about a request shows in the one pill; these are
            // the states the old separate line showed.
            let heardParts: Parts = [(RequestDisplay.heardPrefix, false), ("open my notes in ", false), ("Obsidian", true)]
            let merged: [(String, DisplayLine?, Bool, Mode, Parts?, Bool)] = [
                ("heard-corrected", line(RequestDisplay.heardPrefix + "open my notes in Obsidian"), false, .real, heardParts, false),
                ("intended", line("Open Obsidian"), false, .real, nil, false),
                ("working", line("Working…", .progress), false, .real, nil, false),
                ("hidden-listening", line(RequestDisplay.listeningText, .listening), false, .real, nil, false),
                ("listening-dry-run", line("open my notes in", .listening), false, .dryRun, nil, false),
                ("hover-line", line("Done in 12 ms", .success), true, .real, nil, false),
                ("hint", line(PillVisibility.hint), false, .real, nil, false),
                ("engine-down", nil, false, .real, nil, true),
            ]
            for (label, result, hover, mode, parts, down) in merged {
                let panel = TypePanel(renderMode: true)
                panel.prepareRender(expanded: false, text: "", result: result, hover: hover, mode: mode,
                                    corrected: parts, engineDown: down)
                if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("pill-\(label)-\(schemeName).png")) { written += 1 }
            }
            for (label, expanded, text, result, hover, mode, confirmRow) in pills {
                let panel = TypePanel(renderMode: true)
                panel.prepareRender(expanded: expanded, text: text, result: result, hover: hover, mode: mode,
                                    confirm: confirmRow)
                let name = "pill-\(label)-\(schemeName).png"
                if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent(name)) { written += 1 }
            }
            // Reflex's cursor: arriving with a label, mid-press, and bare.
            let ghosts: [(String, PointerAction, String?, CGFloat, CGFloat, CGFloat)] = [
                ("label", .click, "Send", 0, 0, 1),
                ("press", .press, "Add to Cart", 1.7, 0.5, 0.88),
                ("bare", .focus, nil, 0, 0, 1),
            ]
            for (label, action, text, ring, alpha, squeeze) in ghosts {
                let v = GhostCursorView(frame: NSRect(origin: .zero, size: GhostCursorView.size))
                v.action = action
                v.label = text
                v.ring = ring
                v.ringAlpha = alpha
                v.squeeze = squeeze
                if write(view: v, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("ghost-\(label)-\(schemeName).png")) { written += 1 }
            }
            // Reflex's face: every expression, at real size and at 4x.
            let faces: [(String, BuddyExpression, DisplayLine?, Mode, Bool)] = [
                ("idle", .idle, nil, .real, false),
                ("listening", .listening, line(RequestDisplay.listeningText, .listening), .real, false),
                ("hearing", .hearing, line("open my notes in", .listening), .real, false),
                ("thinking", .thinking, line("Thinking…", .progress), .real, false),
                ("asking", .asking, line("Several apps match: which one?"), .real, false),
                ("happy", .happy, line("Done in 12 ms", .success), .real, false),
                ("sorry", .sorry, line("No match for \u{201C}open flurb\u{201D}", .failure), .real, false),
                ("asleep", .asleep, nil, .real, true),
                ("dry-run", .idle, nil, .dryRun, false),
                ("dry-run-happy", .happy, line("Dry run: would open Calendar.", .success), .dryRun, false),
            ]
            for (label, expr, result, mode, down) in faces {
                for scale: CGFloat in [2, 8] {
                    let panel = TypePanel(renderMode: true)
                    panel.prepareRender(expanded: false, text: "", result: result, hover: false, mode: mode,
                                        engineDown: down, face: true, buddy: expr)
                    let name = "face-\(label)-\(schemeName)\(scale == 2 ? "" : "-4x").png"
                    if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                             to: dir.appendingPathComponent(name), scale: scale) { written += 1 }
                }
            }
            // Voice practice: waiting, heard right, heard wrong, finished.
            let practiceStates: [(String, PracticeState?)] = [
                ("idle", PracticeState(active: true, phrase: "Open my notes in Obsidian", index: 11, total: 60,
                                       lastHeard: nil, lastOk: nil)),
                ("right", PracticeState(active: true, phrase: "Switch to the previous tab", index: 12, total: 60,
                                        lastHeard: "open my notes in obsidian", lastOk: true)),
                ("wrong", PracticeState(active: true, phrase: "Switch to the previous tab", index: 12, total: 60,
                                        lastHeard: "switch to the previous tap", lastOk: false)),
                ("finished", PracticeState(active: false, phrase: nil, index: 60, total: 60, lastHeard: nil, lastOk: nil)),
                ("starting", nil),
            ]
            for (label, st) in practiceStates {
                let vm = PracticeViewModel()
                vm.engineUp = true
                _ = vm.practice.open(engineUp: true)
                if let st { vm.practice.received(st) }
                let view = PracticeView(model: vm, solidBackground: true).environment(\.colorScheme, scheme)
                if write(swiftUI: view, to: dir.appendingPathComponent("practice-\(label)-\(schemeName).png")) { written += 1 }
            }
            let settings = SettingsModel(center: PermissionCenter(system: FakePermissions(granted: true)))
            settings.mode = .real
            let sv = SettingsView(model: settings, toggleLogin: { _ in }, solidBackground: true)
                .environment(\.colorScheme, scheme)
            if write(swiftUI: sv, to: dir.appendingPathComponent("settings-\(schemeName).png")) { written += 1 }
        }
        print("render-ui: wrote \(written) files to \(dir.path)")
        return 0
    }

    private static func write<V: View>(swiftUI view: V, to url: URL) -> Bool {
        let r = ImageRenderer(content: view)
        r.scale = 2
        guard let cg = r.cgImage else { return false }
        return png(NSBitmapImageRep(cgImage: cg), to: url)
    }

    /// Draws an AppKit view onto a desktop-like backdrop.
    /// `scale` is pixels per point (2: real size on a Retina screen).
    private static func write(view: NSView, appearance: NSAppearance, dark: Bool, to url: URL,
                              scale: CGFloat = 2) -> Bool {
        view.appearance = appearance
        let pad: CGFloat = 20
        let size = NSSize(width: view.bounds.width + 2 * pad, height: view.bounds.height + 2 * pad)
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale),
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return false }
        rep.size = size
        // A transparent bitmap (the cached-display one comes back opaque).
        guard let inner = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(view.bounds.width * scale), pixelsHigh: Int(view.bounds.height * scale),
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return false }
        inner.size = view.bounds.size
        appearance.performAsCurrentDrawingAppearance {
            // Drawn straight into a transparent context: cacheDisplay fills
            // the bitmap with an opaque background first.
            if let ctx = NSGraphicsContext(bitmapImageRep: inner) {
                ctx.cgContext.clear(CGRect(origin: .zero, size: CGSize(width: inner.pixelsWide, height: inner.pixelsHigh)))
                view.displayIgnoringOpacity(view.bounds, in: ctx)
            }
        }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        let bg = dark
            ? NSGradient(starting: NSColor(calibratedRed: 0.10, green: 0.11, blue: 0.16, alpha: 1),
                         ending: NSColor(calibratedRed: 0.20, green: 0.16, blue: 0.30, alpha: 1))
            : NSGradient(starting: NSColor(calibratedRed: 0.80, green: 0.84, blue: 0.92, alpha: 1),
                         ending: NSColor(calibratedRed: 0.93, green: 0.90, blue: 0.96, alpha: 1))
        bg?.draw(in: NSRect(origin: .zero, size: size), angle: 90)
        // Source-over: the plain draw(in:) copies, which would punch the
        // backdrop out where the pill is transparent.
        inner.draw(in: NSRect(x: pad, y: pad, width: view.bounds.width, height: view.bounds.height),
                   from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        NSGraphicsContext.restoreGraphicsState()
        return png(rep, to: url)
    }

    private static func png(_ rep: NSBitmapImageRep, to url: URL) -> Bool {
        guard let data = rep.representation(using: .png, properties: [:]) else { return false }
        return (try? data.write(to: url)) != nil
    }
}
