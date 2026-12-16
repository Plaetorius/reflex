// Voice practice…: one calm card. The phrase to read in large type, how to
// say it (the configured talk key), progress, the result of the last press
// (a check when heard right; what was heard, small and neutral, when not),
// Skip and Done. Opening sends `practice_start`; Done or closing the window
// sends `practice_stop`. What to show and send is PracticeModel's answer;
// this file draws it. The engine executes nothing while practice runs, and
// the pill shows nothing for these presses (AppDelegate asks the model).

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

final class PracticeViewModel: ObservableObject {
    @Published var practice = PracticeModel()
    @Published var talkKey = "Right Option"
    @Published var engineUp = false
    var onSkip: () -> Void = {}
    var onDone: () -> Void = {}
    var onShortCommands: () -> Void = {}
}

final class PracticeWindow: NSObject, NSWindowDelegate {
    private let model = PracticeViewModel()
    private var window: NSWindow?
    /// Sends a message to the engine.
    var send: (ShellMessage) -> Void = { _ in }

    override init() {
        super.init()
        model.onSkip = { [weak self] in self?.skip() }
        model.onDone = { [weak self] in self?.window?.close() }
        model.onShortCommands = { [weak self] in self?.shortCommands() }
    }

    /// The talk key's display name, from the hello.
    var talkKey: String {
        get { model.talkKey }
        set { model.talkKey = newValue }
    }

    var holdsTalkKey: Bool { model.practice.holdsTalkKey }
    func routesToPill(_ m: EngineMessage) -> Bool { model.practice.routesToPill(m) }

    func show(engineUp: Bool) {
        model.engineUp = engineUp
        let w = window ?? makeWindow()
        window = w
        if !w.isVisible {
            w.center()
            for m in model.practice.open(engineUp: engineUp) { send(m) }
        }
        NSApp.activate()
        w.makeKeyAndOrderFront(nil)
    }

    func received(_ s: PracticeState) { model.practice.received(s) }

    /// True when the error refused practice (shown in the window).
    func error(_ message: String) -> Bool { model.practice.error(message) }

    func setEngineUp(_ up: Bool) {
        model.engineUp = up
        if !up { model.practice.engineGone() }
    }

    private func skip() { for m in model.practice.skip() { send(m) } }

    private func shortCommands() {
        for m in model.practice.startShortCommands(engineUp: model.engineUp) { send(m) }
    }

    func windowWillClose(_ notification: Notification) {
        for m in model.practice.close() { send(m) }
    }

    private func makeWindow() -> NSWindow {
        let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: PracticeView.size.width, height: PracticeView.size.height),
                         styleMask: [.titled, .closable, .fullSizeContentView], backing: .buffered, defer: true)
        w.title = "Voice practice"
        w.titlebarAppearsTransparent = true
        w.titleVisibility = .hidden
        w.isMovableByWindowBackground = true
        w.isReleasedWhenClosed = false
        w.standardWindowButton(.miniaturizeButton)?.isHidden = true
        w.standardWindowButton(.zoomButton)?.isHidden = true
        if #available(macOS 26, *) {
            w.isOpaque = false
            w.backgroundColor = .clear
        }
        w.delegate = self
        let host = NSHostingView(rootView: PracticeView(model: model))
        host.frame = NSRect(origin: .zero, size: PracticeView.size)
        w.contentView = host
        return w
    }
}

struct PracticeView: View {
    static let size = CGSize(width: 460, height: 320)
    @ObservedObject var model: PracticeViewModel
    var solidBackground = false
    @Environment(\.colorScheme) private var scheme

    private var p: PracticeModel { model.practice }

    var body: some View {
        ZStack {
            background
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Image(systemName: "waveform").font(.system(size: 13, weight: .semibold)).foregroundStyle(Brand.glow)
                    Text("Voice practice").font(.system(size: 13, weight: .semibold))
                    Spacer()
                    if let progress = p.progress, p.phase == .active || p.phase == .finished {
                        Text(p.phase == .finished ? "\(p.state?.total ?? 0) of \(p.state?.total ?? 0)" : progress)
                            .font(.system(size: 12, weight: .medium).monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }
                Text(PracticeModel.privacyLine)
                    .font(.system(size: 11.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 6)
                card.padding(.top, 16)
                Spacer(minLength: 12)
                buttons
            }
            .padding(.horizontal, 26)
            .padding(.top, 34)
            .padding(.bottom, 22)
        }
        .frame(width: PracticeView.size.width, height: PracticeView.size.height)
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(p.headline)
                .font(.system(size: p.phase == .active ? 24 : 20, weight: .semibold, design: .rounded))
                .foregroundStyle(p.phase == .active ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
                .fixedSize(horizontal: false, vertical: true)
                .lineLimit(4)
            HStack(spacing: 6) {
                if p.phase == .active {
                    Image(systemName: "mic.fill").font(.system(size: 11, weight: .semibold)).foregroundStyle(Brand.glow)
                }
                Text(p.detail(talkKey: model.talkKey, engineUp: model.engineUp))
                    .font(.system(size: 12.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            progressBar.padding(.top, 4)
            result.frame(height: 18, alignment: .leading)
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 16, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }

    private var progressBar: some View {
        GeometryReader { g in
            ZStack(alignment: .leading) {
                Capsule().fill(.primary.opacity(0.08))
                Capsule().fill(Brand.accent).frame(width: max(0, g.size.width * p.fraction))
            }
        }
        .frame(height: 4)
        .opacity(p.state == nil ? 0 : 1)
    }

    @ViewBuilder private var result: some View {
        if p.phase == .active, let r = p.lastResult {
            HStack(spacing: 5) {
                if r == .right {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.white, .green)
                        .font(.system(size: 12))
                }
                Text(PracticeModel.line(r))
                    .font(.system(size: 11.5)).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.tail)
            }
        }
    }

    private var buttons: some View {
        HStack(spacing: 8) {
            if p.canStartShortCommands && model.engineUp {
                Button("Short commands") { model.onShortCommands() }
                    .buttonStyle(SmallCapsule(prominent: false))
                    .help("Say short commands like \u{201C}back\u{201D} five times each, so Reflex hears them better.")
            }
            Spacer()
            if p.phase == .active {
                Button("Skip") { model.onSkip() }.buttonStyle(SmallCapsule(prominent: false))
            }
            Button("Done") { model.onDone() }.buttonStyle(SmallCapsule(prominent: true))
                .keyboardShortcut(.defaultAction)
        }
    }

    @ViewBuilder private var background: some View {
        ZStack {
            if solidBackground {
                (scheme == .dark ? Color(red: 0.11, green: 0.11, blue: 0.13) : Color(red: 0.965, green: 0.96, blue: 0.975))
            } else {
                WindowGlass()
                (scheme == .dark ? Color.black.opacity(0.18) : Color.white.opacity(0.25))
            }
            RadialGradient(colors: [Brand.glow.opacity(scheme == .dark ? 0.22 : 0.12), .clear],
                           center: UnitPoint(x: 0.5, y: 0.0), startRadius: 0, endRadius: 280)
        }
        .ignoresSafeArea()
    }
}
