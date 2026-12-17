// `ReflexShell --render-ui <dir> [--icon <icns>]`: renders the onboarding
// (every step, dark and light, with no permission granted and with all
// granted), the request pill (collapsed, expanded with text, every line a
// request shows in it, on hover; dark and light) and Reflex's yarn ball
// (its moments, on plain and busy backgrounds, and its "draw around" loop:
// mid-draw, whole with its label, reduced motion, round a tiny element and
// round the whole screen) to PNG files in <dir>, then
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

/// Made-up microphones for the Settings renders: no device is listed.
private struct FakeMicrophones: AudioInputSource {
    struct Device: AudioInputDevice {
        let uniqueID: String
        let localizedName: String
    }
    func inputDevices() -> [any AudioInputDevice] {
        [Device(uniqueID: "built-in", localizedName: "MacBook Pro Microphone"),
         Device(uniqueID: "usb-1", localizedName: "USB Microphone")]
    }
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
            func line(_ t: String, _ st: LineStyle = .normal, said: Said? = nil) -> DisplayLine {
                DisplayLine(text: t, style: st, hideAfter: nil, said: said)
            }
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
                ("done", false, "", line("Open Calendar", .success), false, .real, nil),
                ("learned", false, "", line("Learned: \u{201C}open my notes\u{201D}", .subtle), false, .real, nil),
                ("failed", false, "", line("No match for \u{201C}open flurb\u{201D}", .failure), false, .real, nil),
                ("confirm-attached", false, "", nil, false, .real,
                 ("Did you mean: open Obsidian?", "Return or say yes · Esc or say no", 0.7)),
                ("confirm-reasons", false, "", nil, false, .real,
                 ("Quit Safari?", "Asks because: closes windows", 0.2)),
                ("listening", false, "", line(RequestDisplay.listeningText, .listening), false, .real, nil),
                ("listening-partial", false, "", line("", .listening, said: Said("switch")), false, .real, nil),
                ("heard", false, "", line("", said: Said("switch back")), false, .real, nil),
                ("speech-loading", false, "", line(RequestDisplay.speechLoadingText, .progress), false, .real, nil),
                ("speech-restarting", false, "",
                 line("Speech: restarting (the speech helper stopped; attempt 2 of 3)", .progress), false, .real, nil),
                ("speech-ready-again", false, "", line("Speech is ready again.", .success), false, .real, nil),
                ("speech-off", false, "",
                 DisplayLine(text: "Speech: off (the speech helper stopped 3 times); typing works. Click to restart Reflex.",
                             style: .failure, hideAfter: nil, action: .restartReflex), false, .real, nil),
                ("understood", false, "", line("Mute the sound", said: Said("make it quiet")), false, .real, nil),
                ("which-one", false, "", line("Which one? 1. Archive (Inbox) or 2. Archive (Drafts)?"), false, .real, nil),
                ("confirm-long", false, "", nil, false, .real,
                 ("Send the message \u{201C}Running ten minutes late, start without me and I will catch up\u{201D} to Alex in Messages?",
                  ConfirmPrompt.detail(["declared:send", "irreversible", "contacts a person", "first time for this app"]), 0.9)),
                ("mic-permission", false, "", DisplayLine(text: "Failed: no microphone permission for Reflex", style: .failure,
                                                          hideAfter: nil, action: .openMicrophoneSettings),
                 false, .real, nil),
            ]
            // Everything about a request shows in the one pill; these are
            // the states the old separate line showed.
            let correctedSaid = Said(parts: [SaidPart("open my notes in "), SaidPart("Obsidian", corrected: true)])
            let longSaid = Said("okay so could you please switch me back to the chat window I had open a minute ago")
            let merged: [(String, DisplayLine?, Bool, Mode, Bool)] = [
                ("heard-corrected", line("", said: correctedSaid), false, .real, false),
                ("heard-corrected-action", line("Open Obsidian", said: correctedSaid), false, .real, false),
                ("intended", line("Back to Grok", said: Said("switch back")), false, .real, false),
                ("heard-same", line("Open Safari", said: Said("open safari")), false, .real, false),
                ("heard-same-done", line("Open Safari", .success, said: Said("open safari")), false, .real, false),
                ("heard-long", line("Back to Grok", said: longSaid), false, .real, false),
                ("heard-long-progress", line("Looking for the chat window…", .progress, said: longSaid), false, .real, false),
                ("heard-done", line("Back to Grok", .success, said: Said("switch back")), false, .real, false),
                ("heard-dry-run", line("Dry run: would back to Grok. Turn on Real input in the menu to act.", .success,
                                       said: Said("switch back")), false, .dryRun, false),
                ("heard-failed", line("No match for \u{201C}open flurb\u{201D}", .failure, said: Said("open flurb")),
                 false, .real, false),
                ("no-speech", line(RequestDisplay.noSpeechText), false, .real, false),
                ("working", line("Working…", .progress), false, .real, false),
                ("hidden-listening", line(RequestDisplay.listeningText, .listening), false, .real, false),
                ("listening-dry-run", line("", .listening, said: Said("open my notes in")), false, .dryRun, false),
                ("hover-line", line("Open Calendar", .success), true, .real, false),
                ("hint", line(PillVisibility.hint), false, .real, false),
                ("engine-down", nil, false, .real, true),
            ]
            // One flow: the green cue, then the action settled (dimmed,
            // calm face); and two quick requests on one pill, whose width
            // holds from one to the next.
            let success = line("Back to Grok", .success, said: Said("switch back"))
            for (label, settled) in [("flow-cue", false), ("flow-settled", true)] {
                let panel = TypePanel(renderMode: true)
                panel.prepareRender(expanded: false, text: "", result: success, hover: false, mode: .real, face: true,
                                    buddy: settled ? .idle : nil, settled: settled)
                if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("pill-\(label)-\(schemeName).png")) { written += 1 }
            }
            let run: [(DisplayLine, Bool)] = [
                (success, true),
                (line(RequestDisplay.listeningText, .listening), false),
                (line("", .listening, said: Said("open my")), false),
                (line("Open Notes", .normal, said: Said("open my notes")), false),
                (line("Open Notes", .success, said: Said("open my notes")), false),
            ]
            let flow = TypePanel(renderMode: true)
            for (i, (l, settled)) in run.enumerated() {
                flow.prepareRender(expanded: false, text: "", result: l, hover: false, mode: .real, face: true,
                                   buddy: settled ? .idle : nil, settled: settled)
                if write(view: flow.renderView, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("pill-flow-run\(i + 1)-\(schemeName).png")) { written += 1 }
            }
            for (label, result, hover, mode, down) in merged {
                // The said-and-done lines also with the face, as the app
                // shows them by default (the cat speaks for Reflex).
                let faces = label.hasPrefix("heard") || label == "intended" || label == "no-speech" ? [false, true] : [false]
                for face in faces {
                    let panel = TypePanel(renderMode: true)
                    panel.prepareRender(expanded: false, text: "", result: result, hover: hover, mode: mode,
                                        engineDown: down, face: face)
                    let name = "pill-\(label)\(face ? "-face" : "")-\(schemeName).png"
                    if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                             to: dir.appendingPathComponent(name)) { written += 1 }
                }
            }
            for (label, expanded, text, result, hover, mode, confirmRow) in pills {
                let panel = TypePanel(renderMode: true)
                panel.prepareRender(expanded: expanded, text: text, result: result, hover: hover, mode: mode,
                                    confirm: confirmRow)
                let name = "pill-\(label)-\(schemeName).png"
                if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent(name)) { written += 1 }
            }
            // Replies in the grown pill: one line, two lines, cut with
            // "More in History"; with the face (telling) and without.
            let replies: [(String, String, Bool)] = [
                ("short", "It's 14:05.", true),
                ("medium", "Your next meeting is Design review at 15:30 in Room 4, with Alex and Sam.", true),
                ("long", "You have three unread messages: Alex asks whether the review moved to Thursday, Sam sent the "
                    + "slides for tomorrow, and the build bot says last night's run failed on the login tests. "
                    + "Nothing else is waiting.", true),
                ("long-noface", "You have three unread messages: Alex asks whether the review moved to Thursday, Sam "
                    + "sent the slides for tomorrow, and the build bot says last night's run failed.", false),
            ]
            for (label, text, face) in replies {
                for scale: CGFloat in [2, 4] {
                    let panel = TypePanel(renderMode: true)
                    panel.prepareRender(expanded: false, text: "", result: nil, hover: false, mode: .real, face: face,
                                        reply: text)
                    let name = "pill-reply-\(label)-\(schemeName)\(scale == 2 ? "" : "-2x").png"
                    if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                             to: dir.appendingPathComponent(name), scale: scale) { written += 1 }
                }
            }
            // Show-me: the ball resting under the element, the ring, the
            // label and the step badge; tied to the cat, and the free ball;
            // on a plain and a busy background. Then step 2 of 3 just after
            // it arrived: the arrow from step 1's element, its ring fading.
            for (label, tied) in [("tied", true), ("free", false)] {
                for busy in [false, true] {
                    for next in [false, true] {
                        let v = showMeView(tied: tied, dark: scheme == .dark, nextStep: next)
                        let name = "showme-\(label)\(next ? "-step2" : "")-\(schemeName)\(busy ? "-busy" : "").png"
                        if write(view: v, appearance: appearance, dark: scheme == .dark, busy: busy,
                                 to: dir.appendingPathComponent(name)) { written += 1 }
                    }
                }
            }
            // Shapes: numbered steps across elements (a box, a loop with its
            // label, an arrow with its label, a label alone), drawn in and
            // part-way in, with the X that closes them shown on hover.
            for (label, t) in [("whole", 2.0), ("drawing", 0.3)] {
                for busy in [false, true] {
                    let v = shapesView(since: t)
                    let name = "shapes-\(label)-\(schemeName)\(busy ? "-busy" : "").png"
                    if write(view: v, appearance: appearance, dark: scheme == .dark, busy: busy,
                             to: dir.appendingPathComponent(name)) { written += 1 }
                }
            }
            // "Which one?": the numbered choices as rows above the pill.
            for (label, text) in [("two", "Which one? 1. Archive (Inbox) or 2. Archive (Drafts)?"),
                                  ("three", "Which one? 1. Send, 2. Send Later or 3. Send and Archive, then close?")] {
                if let c = AskChoices.parse(text) {
                    let v = ChoicesPanel.card(c) { _ in }
                    let name = "choices-\(label)-\(schemeName).png"
                    if write(view: v, appearance: appearance, dark: scheme == .dark,
                             to: dir.appendingPathComponent(name)) { written += 1 }
                }
            }
            // The pill's face muted, and listening hands-free.
            for (label, muted, handsFree) in [("muted", true, false), ("hands-free", false, true)] {
                let panel = TypePanel(renderMode: true)
                panel.prepareRender(expanded: false, text: "", result: nil, hover: false, mode: .real, face: true,
                                    buddy: .idle, muted: muted, handsFree: handsFree)
                for scale: CGFloat in [2, 4] {
                    let name = "pill-\(label)-\(schemeName)\(scale == 2 ? "" : "-2x").png"
                    if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                             to: dir.appendingPathComponent(name), scale: scale) { written += 1 }
                }
            }
            // "Draw around": the loop mid-draw, whole with its label, the
            // reduced-motion form, round a tiny element and round one that
            // fills the screen.
            for scene in CircleScene.allCases {
                let v = circleView(scene)
                let name = "circle-\(scene.rawValue)-\(schemeName).png"
                if write(view: v, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent(name)) { written += 1 }
            }
            // The new settings rows.
            func row<V: View>(_ v: V, _ name: String) {
                let r = v.frame(width: 480).padding(12)
                    .background(scheme == .dark ? Color(white: 0.16) : Color(white: 0.96))
                    .environment(\.colorScheme, scheme)
                let host = NSHostingView(rootView: r)
                host.frame = NSRect(origin: .zero, size: host.fittingSize)
                host.layoutSubtreeIfNeeded()
                if write(view: host, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("settings-\(name)-\(schemeName).png")) { written += 1 }
            }
            row(SpeedRow(mode: .balanced, choose: { _ in }), "speed-balanced")
            row(SpeedRow(mode: .deliberate, choose: { _ in }), "speed-deliberate")
            row(SpeedRow(mode: nil, choose: { _ in }), "speed-unknown")
            row(BackgroundRow(on: true, set: { _ in }), "background-on")
            row(BackgroundRow(on: nil, set: { _ in }), "background-unknown")
            row(ReadAloudRow(on: .constant(false)), "read-aloud-off")
            row(YarnBallRow(on: .constant(true), preview: {}, previewCircle: {}), "yarn-ball-on")
            row(YarnBallRow(on: .constant(false), preview: {}, previewCircle: {}), "yarn-ball-off")
            row(SettingsRow(symbol: "graduationcap", tint: Color(red: 0.55, green: 0.42, blue: 0.95),
                            title: "Learn new commands from what I ask (uses the cloud model)",
                            detail: SettingsText.learnDetail) {
                Toggle("", isOn: .constant(false)).toggleStyle(.switch).labelsHidden()
            }, "learn-off")
            row(SettingsRow(symbol: "cpu", tint: Color(red: 0.35, green: 0.60, blue: 0.55), title: "Local decision model",
                            detail: SettingsText.tier2Detail) {
                Toggle("", isOn: .constant(false)).toggleStyle(.switch).labelsHidden().disabled(true)
            }, "tier2-unknown")
            row(SettingsRow(symbol: "hand.point.up.left", tint: Color(red: 0.95, green: 0.55, blue: 0.25),
                            title: "Show me before acting", detail: SettingsText.showMeDetail) {
                Toggle("", isOn: .constant(true)).toggleStyle(.switch).labelsHidden()
            }, "show-me-on")
            row(SettingsRow(symbol: "ear", tint: Color(red: 0.40, green: 0.70, blue: 0.45),
                            title: "Learn the sound of my short commands", detail: SettingsText.soundMatchDetail) {
                Toggle("", isOn: .constant(false)).toggleStyle(.switch).labelsHidden()
            }, "sound-match-off")
            row(SettingsRow(symbol: "forward", tint: Color(red: 0.30, green: 0.55, blue: 0.90),
                            title: "Start before I finish speaking", detail: SettingsText.actEarlyDetail) {
                Toggle("", isOn: .constant(false)).toggleStyle(.switch).labelsHidden()
            }, "act-early-off")
            row(SettingsRow(symbol: "mic.slash", tint: Color(red: 0.90, green: 0.30, blue: 0.30),
                            title: SettingsText.muteTitle, detail: SettingsText.muteDetail) {
                Toggle("", isOn: .constant(true)).toggleStyle(.switch).labelsHidden()
            }, "mute-on")
            row(HandsFreeRow(on: false, listening: false, muted: false, set: { _ in }), "hands-free-off")
            row(HandsFreeRow(on: true, listening: true, muted: false, set: { _ in }), "hands-free-listening")
            row(HandsFreeRow(on: true, listening: false, muted: true, set: { _ in }), "hands-free-muted")
            let base = EngineSettings(keepAudio: false, logText: true, menusEnabled: true, fallbackEnabled: true,
                                      confirmCountdownMs: 8000)
            func planner(_ p: FallbackProvider, _ o: OpenAIServer?) -> EngineSettings {
                var s = base
                s.fallbackProvider = p
                s.openai = o
                return s
            }
            let localServer = OpenAIServer(label: "lm-studio", baseURL: "http://localhost:1234/v1", model: "qwen3-8b",
                                           local: true, keyAccount: "openai-compatible.lm-studio")
            let cloudServer = OpenAIServer(label: "my-cloud", baseURL: "https://api.example.com/v1", model: "planner-large",
                                           output: .tools, inputUsdPerMtok: 0.5, outputUsdPerMtok: 1.5, local: false,
                                           keyAccount: "openai-compatible.my-cloud")
            var oldBuild = cloudServer
            oldBuild.builtIn = false
            row(PlannerSection(settings: planner(.none, localServer), change: { _ in }), "planner-off")
            row(PlannerSection(settings: planner(.anthropic, localServer), change: { _ in }), "planner-anthropic")
            row(PlannerSection(settings: planner(.openaiCompatible, localServer), change: { _ in }), "planner-local")
            row(PlannerSection(settings: planner(.openaiCompatible, cloudServer), change: { _ in }), "planner-cloud")
            row(PlannerSection(settings: planner(.openaiCompatible, oldBuild), change: { _ in }), "planner-not-built-in")
            row(PlannerSection(settings: nil, change: { _ in }), "planner-unknown")
            var withNotes = base
            withNotes.instructions = "Prefer keyboard shortcuts. In Mail, never send without a subject."
            withNotes.appNotes = ["com.apple.mail": "The Archive button is in the toolbar.",
                                  "com.apple.Notes": "My notes are in the Work folder."]
            withNotes.planMemory = false
            let apps = [NoteableApp(bundleId: "com.apple.Safari", name: "Safari"),
                        NoteableApp(bundleId: "com.apple.Notes", name: "Notes")]
            let names = ["com.apple.mail": "Mail", "com.apple.Notes": "Notes"]
            row(InstructionsSection(settings: withNotes, runningApps: apps, ownBundleId: nil,
                                    appName: { names[$0] }, change: { _ in }), "instructions")
            var empty = base
            empty.instructions = ""
            empty.appNotes = [:]
            empty.planMemory = true
            row(InstructionsSection(settings: empty, runningApps: apps, ownBundleId: nil,
                                    appName: { names[$0] }, change: { _ in }), "instructions-empty")
            row(InstructionsSection(settings: nil, runningApps: [], ownBundleId: nil,
                                    appName: { _ in nil }, change: { _ in }), "instructions-unknown")
            row(SettingsRow(symbol: "checkmark.circle", tint: Color(red: 0.25, green: 0.62, blue: 0.40),
                            title: SettingsText.pickAutoRunTitle, detail: SettingsText.pickAutoRunDetail) {
                Toggle("", isOn: .constant(true)).toggleStyle(.switch).labelsHidden()
            }, "pick-auto-run-on")
            row(SettingsRow(symbol: "text.viewfinder", tint: Color(red: 0.35, green: 0.50, blue: 0.85),
                            title: SettingsText.ocrLocateTitle, detail: SettingsText.ocrLocateDetail) {
                Toggle("", isOn: .constant(false)).toggleStyle(.switch).labelsHidden()
            }, "ocr-locate-off")
            let prefNames = ["com.apple.iCal": "Calendar", "com.apple.Safari": "Safari"]
            row(PreferencesSection(preferences: RememberedPreferences(
                                       nicknames: ["cal": "com.apple.iCal"], defaults: ["browser": "com.apple.Safari"],
                                       notes: ["prefer keyboard shortcuts"]),
                                   engineKnown: true, appName: { prefNames[$0] }, forget: { _ in }), "preferences")
            row(PreferencesSection(preferences: RememberedPreferences(), engineKnown: true, appName: { _ in nil },
                                   forget: { _ in }), "preferences-empty")
            row(PreferencesSection(preferences: nil, engineKnown: true, appName: { _ in nil }, forget: { _ in }),
                "preferences-unknown")
            row(DestinationsSection(items: nil), "destinations-unknown")
            row(DestinationsSection(items: []), "destinations-empty")
            row(DestinationsSection(items: [
                Destination(name: "Speech recognition", host: "", local: true, sends: ["audio"]),
                Destination(name: "Cloud fallback", host: "api.example.com", local: false,
                            sends: ["request text", "routine names"]),
            ]), "destinations-list")
            do {
                let mics = SettingsModel(center: PermissionCenter(system: FakePermissions(granted: true)),
                                         micSource: FakeMicrophones())
                mics.refreshMicrophones()
                row(MicrophoneRow(model: mics, engineValue: "", enabled: true), "microphone-default")
                row(MicrophoneRow(model: mics, engineValue: "usb-1", enabled: true), "microphone-usb")
                row(MicrophoneRow(model: mics, engineValue: "unplugged", enabled: true), "microphone-unplugged")
                row(MicrophoneRow(model: mics, engineValue: nil, enabled: false), "microphone-unknown")
            }
            do {
                var d = RequestDisplay()
                let panel = TypePanel(renderMode: true)
                panel.prepareRender(expanded: false, text: "", result: d.reopened(shortcut: "⌥Space"), hover: false,
                                    mode: .real, face: true)
                if write(view: panel.renderView, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("pill-reopened-\(schemeName).png")) { written += 1 }
            }
            // Reflex's yarn ball: at rest with its strand, mid-roll, patted
            // (squashed) and hopping, with a label, the still form for
            // reduced motion; on a plain and a busy background, real size
            // and 4x.
            for (label, scene) in yarnScenes {
                for busy in [false, true] {
                    for scale: CGFloat in [2, 8] {
                        let v = yarnView(scene)
                        let name = "yarn-\(label)-\(schemeName)\(busy ? "-busy" : "")\(scale == 2 ? "" : "-4x").png"
                        if write(view: v, appearance: appearance, dark: scheme == .dark, busy: busy,
                                 to: dir.appendingPathComponent(name), scale: scale) { written += 1 }
                    }
                }
            }
            // The yarn ball tied to the cat in the pill: leaving the cat,
            // mid-screen, at a far target with its label, reeling back, and
            // the reduced-motion form.
            for scene in TetherScene.allCases {
                for scale: CGFloat in [2, 4] {
                    let box = tetherView(scene)
                    let name = "tether-\(scene)-\(schemeName)\(scale == 2 ? "" : "-2x").png"
                    if write(view: box, appearance: appearance, dark: scheme == .dark,
                             to: dir.appendingPathComponent(name), scale: scale) { written += 1 }
                }
            }
            // The string leaving the pill for targets in eight directions
            // (the pill in the middle of the canvas, the ball arrived).
            let dirs: [(String, CGFloat, CGFloat)] = [
                ("n", 0, 1), ("ne", 1, 1), ("e", 1, 0), ("se", 1, -1),
                ("s", 0, -1), ("sw", -1, -1), ("w", -1, 0), ("nw", -1, 1),
            ]
            for (name, dx, dy) in dirs {
                let canvas = CGSize(width: 860, height: 560)
                let c = CGPoint(x: canvas.width / 2, y: canvas.height / 2)
                let target = CGPoint(x: c.x + dx * 330, y: c.y + dy * 210)
                let v = tetherView(.arrived, canvas: canvas, target: target, pillCentre: c)
                if write(view: v, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("tether-dir-\(name)-\(schemeName).png")) { written += 1 }
            }
            // Reflex's face: every expression, at real size and at 4x.
            let faces: [(String, BuddyExpression, DisplayLine?, Mode, Bool)] = [
                ("idle", .idle, nil, .real, false),
                ("listening", .listening, line(RequestDisplay.listeningText, .listening), .real, false),
                ("hearing", .hearing, line("open my notes in", .listening), .real, false),
                ("thinking", .thinking, line("Thinking…", .progress), .real, false),
                ("asking", .asking, line("Several apps match: which one?"), .real, false),
                ("happy", .happy, line("Back to Grok", .success, said: Said("switch back")), .real, false),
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
                ("short", PracticeState(active: true, phrase: "back", index: 3, total: 40,
                                        lastHeard: nil, lastOk: true)),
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
            let settings = SettingsModel(center: PermissionCenter(system: FakePermissions(granted: true)),
                                         micSource: FakeMicrophones())
            settings.refreshMicrophones()
            settings.mode = .real
            let sv = SettingsView(model: settings, toggleLogin: { _ in }, solidBackground: true)
                .environment(\.colorScheme, scheme)
            if write(swiftUI: sv, to: dir.appendingPathComponent("settings-\(schemeName).png")) { written += 1 }
            // The Automation row: before the engine says, mixed states, and
            // when the engine cannot ask.
            let sys = "com.apple.systemevents", finder = "com.apple.finder"
            let automationStates: [(String, [AutomationTarget]?, Bool)] = [
                ("unknown", nil, false),
                ("not-asked", [AutomationTarget(bundleId: sys, name: "System Events", state: .notAsked),
                               AutomationTarget(bundleId: finder, name: "Finder", state: .notAsked)], false),
                ("granted-denied", [AutomationTarget(bundleId: sys, name: "System Events", state: .granted),
                                    AutomationTarget(bundleId: finder, name: "Finder", state: .denied)], false),
                ("cannot-ask", [AutomationTarget(bundleId: sys, name: "System Events", state: .unknown),
                                AutomationTarget(bundleId: finder, name: "Finder", state: .unknown)], true),
            ]
            for (label, answer, cannot) in automationStates {
                let m = AutomationModel()
                m.answer = answer
                m.cannotAsk = cannot
                let card = AutomationCard(model: m)
                    .frame(width: 456).padding(12)
                    .background(scheme == .dark ? Color(white: 0.16) : Color(white: 0.96))
                    .environment(\.colorScheme, scheme)
                let host = NSHostingView(rootView: card)
                host.frame = NSRect(origin: .zero, size: host.fittingSize)
                host.layoutSubtreeIfNeeded()
                if write(view: host, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("automation-\(label)-\(schemeName).png")) { written += 1 }
            }
            // The yarn ball's row with its Preview button, on and off, as an
            // AppKit hosting view (the switch draws there).
            for on in [true, false] {
                let row = YarnBallRow(on: .constant(on), preview: {})
                    .frame(width: 480).padding(12)
                    .background(scheme == .dark ? Color(white: 0.16) : Color(white: 0.96))
                    .environment(\.colorScheme, scheme)
                let host = NSHostingView(rootView: row)
                host.frame = NSRect(origin: .zero, size: host.fittingSize)
                host.layoutSubtreeIfNeeded()
                if write(view: host, appearance: appearance, dark: scheme == .dark,
                         to: dir.appendingPathComponent("settings-yarn-row-\(on ? "on" : "off")-\(schemeName).png")) {
                    written += 1
                }
            }
        }
        // The menu-bar cat (a template image, tinted as the system does on
        // a light and a dark bar) in each state, real size and 4x; the app
        // icon at 1024 and 32 px.
        let looks: [(String, MenuBarLook)] = [
            ("real", .of(dryRun: false, listening: false, engineUp: true)),
            ("listening", .of(dryRun: false, listening: true, engineUp: true)),
            ("dry", .of(dryRun: true, listening: false, engineUp: true)),
            ("dry-listening", .of(dryRun: true, listening: true, engineUp: true)),
            ("off", .of(dryRun: false, listening: false, engineUp: false)),
            ("muted", .of(dryRun: false, listening: true, engineUp: true, muted: true)),
            ("dry-muted", .of(dryRun: true, listening: false, engineUp: true, muted: true)),
        ]
        for dark in [false, true] {
            for scale in [2, 8] {
                let w = 40, h = 24
                guard let ctx = CGContext(data: nil, width: w * scale, height: h * scale, bitsPerComponent: 8,
                                          bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { continue }
                var rows: [CGImage] = []
                for (_, look) in looks {
                    ctx.clear(CGRect(x: 0, y: 0, width: w * scale, height: h * scale))
                    ctx.setFillColor(dark ? CGColor(red: 0.16, green: 0.16, blue: 0.18, alpha: 1)
                                          : CGColor(red: 0.93, green: 0.93, blue: 0.94, alpha: 1))
                    ctx.fill(CGRect(x: 0, y: 0, width: w * scale, height: h * scale))
                    ctx.saveGState()
                    ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
                    ctx.translateBy(x: 8, y: 3)
                    ctx.beginTransparencyLayer(auxiliaryInfo: nil)
                    look.draw(in: ctx)
                    ctx.setBlendMode(.sourceIn)
                    ctx.setFillColor(dark ? CGColor(gray: 1, alpha: 0.92) : CGColor(gray: 0, alpha: 0.85))
                    ctx.fill(CGRect(x: -8, y: -3, width: CGFloat(w), height: CGFloat(h)))
                    ctx.endTransparencyLayer()
                    ctx.restoreGState()
                    if let img = ctx.makeImage() { rows.append(img) }
                }
                // One strip: the states side by side.
                guard let strip = CGContext(data: nil, width: w * scale * rows.count, height: h * scale, bitsPerComponent: 8,
                                            bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { continue }
                for (i, img) in rows.enumerated() {
                    strip.draw(img, in: CGRect(x: i * w * scale, y: 0, width: w * scale, height: h * scale))
                }
                if let img = strip.makeImage(),
                   png(NSBitmapImageRep(cgImage: img), to: dir.appendingPathComponent(
                       "menubar-\(looks.map(\.0).joined(separator: "_"))-\(dark ? "dark" : "light")\(scale == 2 ? "" : "-4x").png")) {
                    written += 1
                }
            }
        }
        for px in [1024, 32] {
            guard let ctx = CGContext(data: nil, width: px, height: px, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpaceCreateDeviceRGB(),
                                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { continue }
            AppIconArt.draw(in: ctx, side: CGFloat(px))
            if let img = ctx.makeImage(), png(NSBitmapImageRep(cgImage: img), to: dir.appendingPathComponent("app-icon-\(px).png")) {
                written += 1
            }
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
    private static func write(view: NSView, appearance: NSAppearance, dark: Bool, busy: Bool = false, to url: URL,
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
        if busy { drawBusy(size: size, dark: dark) }
        // Source-over: the plain draw(in:) copies, which would punch the
        // backdrop out where the pill is transparent.
        inner.draw(in: NSRect(x: pad, y: pad, width: view.bounds.width, height: view.bounds.height),
                   from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        NSGraphicsContext.restoreGraphicsState()
        return png(rep, to: url)
    }

    /// A busy desktop: coloured blocks, stripes and text, as a photo or a
    /// cluttered window might be.
    private static func drawBusy(size: NSSize, dark: Bool) {
        let colours: [NSColor] = [.systemRed, .systemOrange, .systemYellow, .systemGreen, .systemTeal,
                                  .systemBlue, .systemPurple, .systemPink, .white, .black, .brown, .gray]
        var i = 0
        var y: CGFloat = 0
        while y < size.height {
            var x: CGFloat = 0
            while x < size.width {
                colours[(i * 7 + Int(y / 9)) % colours.count].withAlphaComponent(0.85).setFill()
                NSRect(x: x, y: y, width: 23, height: 17).fill()
                x += 23
                i += 1
            }
            y += 17
        }
        let text = NSAttributedString(string: String(repeating: "Send Archive Reply Forward Inbox ", count: 6),
                                      attributes: [.font: NSFont.systemFont(ofSize: 12, weight: .bold),
                                                   .foregroundColor: dark ? NSColor.white : NSColor.black])
        var ty: CGFloat = 6
        while ty < size.height {
            text.draw(at: NSPoint(x: -ty, y: ty))
            ty += 34
        }
    }

    enum YarnScene { case rest, rolling, patted, hop, label, wiggle, reduced }
    static let yarnScenes: [(String, YarnScene)] = [
        ("rest", .rest), ("rolling", .rolling), ("patted", .patted), ("hop", .hop), ("label", .label),
        ("wiggle", .wiggle), ("reduced", .reduced),
    ]

    /// A yarn-ball view at a moment of a scene: the glide and the strand
    /// simulated as the window does, at 120 steps a second.
    static func yarnView(_ scene: YarnScene) -> GhostCursorView {
        let v = GhostCursorView(frame: NSRect(origin: .zero, size: GhostCursorView.size))
        let a = GhostCursorView.anchor
        let target = CGPoint(x: 400, y: 300)
        let from = CGPoint(x: 220, y: 360)
        let g = GhostCursor.Glide(from: from, to: target, reduced: false)
        var string = YarnString(head: from, side: -1, floorDepth: Yarn.radius)
        var angle: CGFloat = 0
        var p = from
        let dt = 1.0 / 120
        func run(until end: Double, action: PointerAction?, after arrival: Bool) -> YarnPose {
            var t = 0.0
            var pose = YarnPose()
            while t < end {
                t += dt
                if !arrival {
                    let q = g.position(at: t)
                    angle = Yarn.roll(angle, from: p, to: q)
                    p = q
                } else if let action {
                    pose = Yarn.pose(action, at: t, reduced: false) ?? YarnPose()
                }
                string.step(head: CGPoint(x: p.x + pose.shift, y: p.y + pose.lift), dt: dt)
            }
            return pose
        }
        switch scene {
        case .reduced:
            v.strand = YarnString.resting(head: a, floorDepth: Yarn.radius).points
            return v
        case .rolling:
            _ = run(until: g.duration * 0.6, action: nil, after: false)
        case .rest, .label:
            _ = run(until: g.duration, action: nil, after: false)
            _ = run(until: 1.0, action: nil, after: true)
            v.label = scene == .label ? "Send" : nil
        case .patted, .hop, .wiggle:
            _ = run(until: g.duration, action: nil, after: false)
            let action: PointerAction = scene == .wiggle ? .type : .click
            let at = scene == .patted ? 0.045 : (scene == .hop ? 0.17 : 0.12)
            v.pose = run(until: at, action: action, after: true)
            v.label = scene == .wiggle ? "Message" : "Add to Cart"
        }
        v.angle = angle
        v.strand = string.points.map { CGPoint(x: $0.x - p.x + a.x, y: $0.y - p.y + a.y) }
        return v
    }

    enum TetherScene: String, CaseIterable, CustomStringConvertible {
        case leaving, middle, arrived, reeling, reduced
        var description: String { rawValue }
    }

    /// A screen-like canvas with the pill at the bottom centre and the yarn
    /// ball tied to its cat, at a moment of a run simulated as the window
    /// does it (YarnPointer and YarnLine at 120 steps a second).
    /// Where the string leaves the pill for a target, in the canvas.
    static func tie(_ panel: TypePanel, pill: NSView, toward target: CGPoint) -> YarnTie {
        let o = pill.frame.origin
        let local = panel.yarnTieInRoot(toward: CGPoint(x: target.x - o.x, y: target.y - o.y))
        return YarnTie(point: CGPoint(x: local.point.x + o.x, y: local.point.y + o.y),
                       pill: local.pill.offsetBy(dx: o.x, dy: o.y))
    }

    /// `target` and `pillCentre` default to the tether scenes' (a far
    /// target up and right, the pill at the bottom centre).
    static func tetherView(_ scene: TetherScene, canvas: CGSize = CGSize(width: 760, height: 420),
                           target customTarget: CGPoint? = nil, pillCentre: CGPoint? = nil) -> NSView {
        let box = NSView(frame: NSRect(origin: .zero, size: canvas))
        let panel = TypePanel(renderMode: true)
        panel.prepareRender(expanded: false, text: "", result: DisplayLine(text: "Working…", style: .progress, hideAfter: nil),
                            hover: false, mode: .real, face: true, buddy: .thinking)
        let pill = panel.renderView
        func placePill() {
            if let c = pillCentre {
                pill.frame.origin = CGPoint(x: (c.x - pill.bounds.width / 2).rounded(), y: (c.y - pill.bounds.height / 2).rounded())
            } else {
                pill.frame.origin = CGPoint(x: ((canvas.width - pill.bounds.width) / 2).rounded(), y: 16)
            }
        }
        placePill()
        let target = customTarget ?? CGPoint(x: canvas.width - 150, y: canvas.height - 70)
        let tie = tie(panel, pill: pill, toward: target)
        let anchor = tie.point
        let reduced = scene == .reduced
        var run = YarnPointer()
        let dt = 1.0 / 120
        var t = 0.0
        run.point(to: target, action: .click, anchor: anchor, pointer: .zero, screens: [], reduced: reduced, now: t)
        var line = YarnLine(anchor: anchor, ball: anchor,
                            count: YarnLine.pointCount(distance: hypot(target.x - anchor.x, target.y - anchor.y)))
        var frame = YarnPointer.Frame()
        func advance(_ seconds: Double) {
            let end = t + seconds
            while t < end - 1e-9 {
                t += dt
                frame = run.tick(now: t, anchor: anchor)
                let b = CGPoint(x: frame.position.x + frame.pose.shift, y: frame.position.y + frame.pose.lift)
                line.step(anchor: anchor, ball: b, dt: dt, avoid: tie.pill.insetBy(dx: -0.5, dy: -0.5))
            }
        }
        let glide = GhostCursor.Glide(from: anchor, to: target, reduced: false).duration
        switch scene {
        case .leaving: advance(glide * 0.03)
        case .middle: advance(glide * 0.5)
        case .arrived, .reduced: advance(1.0)
        case .reeling:
            advance(1.0)
            run.hide(anchor: anchor, now: t)
            advance(YarnPointer.reel * 0.5)
        }
        let v = GhostCursorView(frame: NSRect(origin: .zero, size: canvas))
        v.ballAt = frame.position
        v.ballScale = frame.scale
        v.pose = frame.pose
        v.angle = run.angle
        v.label = scene == .arrived || scene == .reduced ? "Send" : nil
        if reduced {
            v.thin = true
            v.strand = [anchor, frame.position]
        } else {
            v.strand = line.points
        }
        v.occluder = tie.pill
        // The cat watches its ball.
        panel.prepareRender(expanded: false, text: "", result: DisplayLine(text: "Working…", style: .progress, hideAfter: nil),
                            hover: false, mode: .real, face: true, buddy: .thinking,
                            watch: reduced ? nil : Buddy.watch(ball: frame.position, face: anchor))
        placePill()
        box.addSubview(pill)
        box.addSubview(v)
        return box
    }

    /// A screen-like canvas: a window with a few buttons, the pill at the
    /// bottom with its cat, and show-me pointing at "Send" (step 1 of 3):
    /// the ball at rest below it, the ring round it, the caption.
    /// `nextStep`: step 2 of 3 instead, the arrow from "Attach" (step 1)
    /// drawn whole, the old ring part faded.
    static func showMeView(tied: Bool, dark: Bool, nextStep: Bool = false) -> NSView {
        let canvas = CGSize(width: 640, height: 360)
        let box = NSView(frame: NSRect(origin: .zero, size: canvas))
        let window = FakeWindow(frame: NSRect(x: 150, y: 150, width: 420, height: 170))
        box.addSubview(window)
        let send = CGRect(x: window.frame.minX + window.send.minX, y: window.frame.minY + window.send.minY,
                          width: window.send.width, height: window.send.height)
        let panel = TypePanel(renderMode: true)
        panel.prepareRender(expanded: false, text: "", result: nil, hover: false, mode: .real, face: true, buddy: .idle)
        let pill = panel.renderView
        pill.frame.origin = CGPoint(x: 40, y: 16)
        let rest = ShowMe.rest(for: send, below: send.minY)
        let tie = tie(panel, pill: pill, toward: rest)
        let anchor = tie.point
        var run = YarnPointer()
        run.point(to: rest, action: .focus, anchor: tied ? anchor : nil, pointer: CGPoint(x: 600, y: 60), screens: [],
                  reduced: false, now: 0, hold: true)
        var line = YarnLine(anchor: anchor, ball: anchor,
                            count: YarnLine.pointCount(distance: hypot(rest.x - anchor.x, rest.y - anchor.y)))
        var tail = YarnString(head: CGPoint(x: 600, y: 60), side: 1, floorDepth: Yarn.radius)
        var frame = YarnPointer.Frame()
        var t = 0.0
        while t < 2 {
            t += 1.0 / 120
            frame = run.tick(now: t, anchor: tied ? anchor : nil)
            if tied { line.step(anchor: anchor, ball: frame.position, dt: 1.0 / 120, avoid: tie.pill) }
            else { tail.step(head: frame.position, dt: 1.0 / 120) }
        }
        let v = GhostCursorView(frame: NSRect(origin: .zero, size: canvas))
        v.ballAt = frame.position
        v.ballScale = frame.scale
        v.angle = run.angle
        v.ring = send
        let a = Annotation(x: 0, y: 0, w: 1, h: 1, label: "Send", step: nextStep ? 2 : 1, total: 3)
        v.label = ShowMe.label(a)
        v.badge = StepBadge.text(step: a.step, total: a.total)
        if nextStep {
            let attach = window.attach.offsetBy(dx: window.frame.minX, dy: window.frame.minY)
            v.prevRing = attach
            v.arrow = StepArrow(from: attach, to: send, within: CGRect(origin: .zero, size: canvas))
            v.arrowProgress = 1
            v.arrowAlpha = StepArrowTiming.alpha(since: 1.25)
        }
        v.strand = tied ? line.points : tail.points
        if tied { v.occluder = tie.pill }
        panel.prepareRender(expanded: false, text: "", result: nil, hover: false, mode: .real, face: true, buddy: .idle,
                            watch: Buddy.watch(ball: frame.position, face: anchor))
        pill.frame.origin = CGPoint(x: 40, y: 16)
        if tied { box.addSubview(pill) }
        box.addSubview(v)
        return box
    }

    /// A screen-like canvas with shapes over a window: step 1 a box round
    /// "Attach", step 2 a loop round "Send" with its label, an arrow from
    /// "Emoji" to the text with a label, and a label alone; `since`
    /// seconds after they came. The X shows over the loop, as on hover.
    static func shapesView(since: Double) -> NSView {
        let canvas = CGSize(width: 640, height: 360)
        let box = NSView(frame: NSRect(origin: .zero, size: canvas))
        let window = FakeWindow(frame: NSRect(x: 150, y: 150, width: 420, height: 170))
        box.addSubview(window)
        func onCanvas(_ r: CGRect) -> CGRect { r.offsetBy(dx: window.frame.minX, dy: window.frame.minY) }
        let attach = onCanvas(window.attach), send = onCanvas(window.send)
        let emoji = onCanvas(CGRect(x: 100, y: 14, width: 76, height: 26))
        // Shapes in the engine's space (y down) on a canvas-sized "screen".
        let h = Double(canvas.height)
        func engine(_ r: CGRect) -> (Double, Double, Double, Double) {
            (Double(r.minX), h - Double(r.maxY), Double(r.width), Double(r.height))
        }
        let screens = [(frame: CGRect(origin: .zero, size: canvas), visible: CGRect(x: 0, y: 0, width: canvas.width,
                                                                                    height: canvas.height - 24))]
        var list: [ScreenShape] = []
        let (ax, ay, aw, ah) = engine(attach)
        list.append(ScreenShape(id: "1", kind: .box, x: ax, y: ay, w: aw, h: ah, number: 1))
        let (sx, sy, sw, sh) = engine(send)
        list.append(ScreenShape(id: "2", kind: .circle, x: sx, y: sy, w: sw, h: sh, label: "Send", number: 2))
        let (ex, ey, ew, eh) = engine(emoji)
        list.append(ScreenShape(id: "3", kind: .arrow, x: ex, y: ey, w: ew, h: eh, toX: 330, toY: 70, label: "Then here"))
        list.append(ScreenShape(id: "4", kind: .label, x: 40, y: 300, w: 0, h: 0, label: "3 steps"))
        // Dropped: in the menu-bar strip.
        list.append(ScreenShape(id: "5", kind: .box, x: 300, y: 2, w: 40, h: 16, number: 9))
        let v = ShapesView(frame: NSRect(origin: .zero, size: canvas))
        let placed = list.compactMap { ShapeGeometry.place($0, mainHeight: canvas.height, screens: screens) }
        v.shapes = placed.map { p in
            (p, ShapeTiming.progress(p.kind, since: since, reduced: false), ShapeTiming.alpha(since: since, reduced: false))
        }
        box.addSubview(v)
        if since > 1, let loop = placed.first(where: { $0.kind == .circle }) {
            let x = CloseHover.xRect(for: loop.extent, area: screens[0].visible)
            box.addSubview(CloseXView(frame: x))
        }
        return box
    }

    enum CircleScene: String, CaseIterable {
        case midDraw = "mid-draw", complete, reduced, small, large
    }

    /// A screen-like canvas: a calendar window, the pill at the bottom with
    /// its cat, and "draw around" looping yarn round the next meeting (a
    /// tiny dot for `small`, the whole canvas for `large`), simulated as
    /// the window does it (YarnPointer, YarnLine and YarnLoop at 120 steps
    /// a second).
    static func circleView(_ scene: CircleScene) -> NSView {
        let canvas = CGSize(width: 640, height: 380)
        let area = CGRect(origin: .zero, size: canvas)
        let box = NSView(frame: NSRect(origin: .zero, size: canvas))
        let cal = FakeCalendar(frame: NSRect(x: 150, y: 120, width: 450, height: 240))
        box.addSubview(cal)
        let target: CGRect
        switch scene {
        case .small: target = cal.dot.offsetBy(dx: cal.frame.minX, dy: cal.frame.minY)
        case .large: target = area
        default: target = cal.meeting.offsetBy(dx: cal.frame.minX, dy: cal.frame.minY)
        }
        let reduced = scene == .reduced
        let result = DisplayLine(text: "Your next meeting: Design review", style: .normal, hideAfter: nil)
        let panel = TypePanel(renderMode: true)
        panel.prepareRender(expanded: false, text: "", result: result, hover: false, mode: .real, face: true, buddy: .idle)
        let pill = panel.renderView
        pill.frame.origin = CGPoint(x: 40, y: 16)
        // As the window does it: the loop starts nearest the cat, and the
        // string leaves the pill facing the loop's start.
        let first = tie(panel, pill: pill, toward: CGPoint(x: target.midX, y: target.midY)).point
        let loop = YarnLoop(frame: target, within: area, from: first)
        let to = reduced ? loop.end : loop.start
        let tie = tie(panel, pill: pill, toward: to)
        let anchor = tie.point
        var run = YarnPointer()
        run.point(to: to, action: .focus, anchor: anchor, pointer: .zero, screens: [], reduced: reduced, now: 0, hold: true)
        var line = YarnLine(anchor: anchor, ball: anchor,
                            count: YarnLine.pointCount(distance: hypot(to.x - anchor.x, to.y - anchor.y)))
        var frame = YarnPointer.Frame()
        var t = 0.0, arrived: Double?, u = 0.0
        let dt = 1.0 / 120
        let stopAfter = scene == .midDraw ? YarnCircleTiming.draw * 0.5 : YarnCircleTiming.draw + 1.2
        while t < 10 {
            t += dt
            frame = run.tick(now: t, anchor: anchor)
            if arrived == nil, run.phase == .arrived { arrived = t }
            if let a = arrived {
                u = YarnCircleTiming.progress(sinceArrived: t - a, reduced: reduced)
                if !reduced {
                    run.drag(to: loop.point(at: u))
                    frame.position = run.position ?? frame.position
                }
            }
            // While the loop is laid the string ends at its start.
            let end = arrived != nil && !reduced ? loop.start : frame.position
            if !reduced { line.step(anchor: anchor, ball: end, dt: dt, avoid: tie.pill.insetBy(dx: -0.5, dy: -0.5)) }
            if let a = arrived, t - a >= stopAfter { break }
        }
        let v = GhostCursorView(frame: NSRect(origin: .zero, size: canvas))
        v.ballAt = frame.position
        v.ballScale = frame.scale
        v.angle = run.angle
        var drawn: [CGPoint] = []
        loop.drawn(upTo: u, into: &drawn)
        v.loop = drawn
        v.loopBox = loop.box
        v.loopAlpha = YarnCircleTiming.alpha(sinceArrived: arrived.map { t - $0 }, sinceCleared: nil, reduced: reduced)
        v.label = scene == .midDraw ? nil : CirclePreview.label
        if reduced {
            v.thin = true
            v.strand = [anchor, frame.position]
        } else {
            v.strand = line.points
        }
        v.occluder = tie.pill
        panel.prepareRender(expanded: false, text: "", result: result, hover: false, mode: .real, face: true, buddy: .idle,
                            watch: reduced ? nil : Buddy.watch(ball: frame.position, face: anchor))
        pill.frame.origin = CGPoint(x: 40, y: 16)
        box.addSubview(pill)
        box.addSubview(v)
        return box
    }

    /// A calendar window for the circle render: a title bar with a status
    /// dot, three day columns, a few events.
    final class FakeCalendar: NSView {
        /// The next meeting's frame, and the small status dot, in this view.
        var meeting: CGRect { CGRect(x: 168, y: 92, width: 128, height: 40) }
        var dot: CGRect { CGRect(x: bounds.width - 24, y: bounds.height - 18, width: 8, height: 8) }
        override func draw(_ dirtyRect: NSRect) {
            let b = bounds
            let shape = NSBezierPath(roundedRect: b, xRadius: 10, yRadius: 10)
            NSColor.windowBackgroundColor.setFill()
            shape.fill()
            NSColor.labelColor.withAlphaComponent(0.15).setStroke()
            shape.stroke()
            NSColor.labelColor.withAlphaComponent(0.06).setFill()
            NSRect(x: 0, y: b.height - 28, width: b.width, height: 28).fill()
            for (i, c) in [NSColor.systemRed, .systemYellow, .systemGreen].enumerated() {
                c.setFill()
                NSBezierPath(ovalIn: NSRect(x: 12 + CGFloat(i) * 18, y: b.height - 20, width: 11, height: 11)).fill()
            }
            NSColor.systemGreen.setFill()
            NSBezierPath(ovalIn: dot).fill()
            func text(_ s: String, _ p: NSPoint, size: CGFloat = 11, weight: NSFont.Weight = .regular,
                      color: NSColor = .labelColor) {
                NSAttributedString(string: s, attributes: [.font: NSFont.systemFont(ofSize: size, weight: weight),
                                                           .foregroundColor: color]).draw(at: p)
            }
            let colW: CGFloat = (b.width - 32) / 3
            for (i, day) in ["Mon 14", "Tue 15", "Wed 16"].enumerated() {
                let x = 16 + CGFloat(i) * colW
                text(day, NSPoint(x: x + 4, y: b.height - 50), weight: .semibold, color: .secondaryLabelColor)
                if i > 0 {
                    NSColor.labelColor.withAlphaComponent(0.08).setFill()
                    NSRect(x: x - 1, y: 12, width: 1, height: b.height - 70).fill()
                }
            }
            func event(_ r: CGRect, _ title: String, _ time: String, _ c: NSColor) {
                c.withAlphaComponent(0.22).setFill()
                NSBezierPath(roundedRect: r, xRadius: 5, yRadius: 5).fill()
                c.setFill()
                NSRect(x: r.minX, y: r.minY + 3, width: 3, height: r.height - 6).fill()
                text(title, NSPoint(x: r.minX + 8, y: r.maxY - 17), weight: .semibold)
                text(time, NSPoint(x: r.minX + 8, y: r.maxY - 31), size: 10, color: .secondaryLabelColor)
            }
            event(CGRect(x: 20, y: 120, width: 128, height: 40), "Standup", "09:30", .systemBlue)
            event(CGRect(x: 20, y: 40, width: 128, height: 50), "Focus time", "13:00", .systemGray)
            event(meeting, "Design review", "14:00", .systemPurple)
            event(CGRect(x: 316, y: 132, width: 118, height: 40), "1:1", "10:00", .systemOrange)
        }
    }

    /// A plain app window for the show-me render: a title bar, a text
    /// area and three buttons.
    final class FakeWindow: NSView {
        /// The Send button's frame in this view.
        var send: CGRect { CGRect(x: bounds.width - 92, y: 14, width: 76, height: 26) }
        var attach: CGRect { CGRect(x: 16, y: 14, width: 76, height: 26) }
        override func draw(_ dirtyRect: NSRect) {
            let b = bounds
            let shape = NSBezierPath(roundedRect: b, xRadius: 10, yRadius: 10)
            NSColor.windowBackgroundColor.setFill()
            shape.fill()
            NSColor.labelColor.withAlphaComponent(0.15).setStroke()
            shape.stroke()
            NSColor.labelColor.withAlphaComponent(0.06).setFill()
            NSRect(x: 0, y: b.height - 28, width: b.width, height: 28).fill()
            for (i, c) in [NSColor.systemRed, .systemYellow, .systemGreen].enumerated() {
                c.setFill()
                NSBezierPath(ovalIn: NSRect(x: 12 + CGFloat(i) * 18, y: b.height - 20, width: 11, height: 11)).fill()
            }
            NSColor.textBackgroundColor.setFill()
            NSBezierPath(roundedRect: NSRect(x: 16, y: 52, width: b.width - 32, height: b.height - 92),
                         xRadius: 6, yRadius: 6).fill()
            let body = NSAttributedString(string: "Running ten minutes late, start without me.", attributes: [
                .font: NSFont.systemFont(ofSize: 12), .foregroundColor: NSColor.labelColor])
            body.draw(at: NSPoint(x: 26, y: b.height - 62))
            func button(_ r: CGRect, _ title: String, prominent: Bool) {
                let p = NSBezierPath(roundedRect: r, xRadius: 6, yRadius: 6)
                (prominent ? NSColor.controlAccentColor : NSColor.labelColor.withAlphaComponent(0.08)).setFill()
                p.fill()
                let t = NSAttributedString(string: title, attributes: [
                    .font: NSFont.systemFont(ofSize: 12, weight: .medium),
                    .foregroundColor: prominent ? NSColor.white : NSColor.labelColor])
                let s = t.size()
                t.draw(at: NSPoint(x: r.midX - s.width / 2, y: r.midY - s.height / 2))
            }
            button(attach, "Attach", prominent: false)
            button(CGRect(x: 100, y: 14, width: 76, height: 26), "Emoji", prominent: false)
            button(send, "Send", prominent: true)
        }
    }

    private static func png(_ rep: NSBitmapImageRep, to url: URL) -> Bool {
        guard let data = rep.representation(using: .png, properties: [:]) else { return false }
        return (try? data.write(to: url)) != nil
    }
}
