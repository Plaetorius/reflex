// The onboarding's look, in SwiftUI (hosted in OnboardingWindow). State and
// decisions come from OnboardingFlow and PermissionCenter (ReflexShellCore);
// this file only draws them and forwards presses.
//
// Only custom button styles are used, so the same views render offscreen
// (--render-ui) as on screen. Glass and vibrancy do not render offscreen;
// `solidBackground` swaps in a representative solid colour there.

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

/// What the views read; OnboardingWindow owns it and publishes changes.
final class OnboardingModel: ObservableObject {
    let center: PermissionCenter
    @Published var flow: OnboardingFlow
    /// Bumped when a permission state changes (PermissionCenter is a class).
    @Published var revision = 0
    @Published var mode: Mode = .dryRun
    @Published var shortcut = HotKeySpec.default.display
    @Published var result = ""

    var onContinue: () -> Void = {}
    var onBack: () -> Void = {}
    var onSkip: () -> Void = {}
    var onPress: (Permission) -> Void = { _ in }
    var onRelaunch: () -> Void = {}
    var onTurnOnReal: () -> Void = {}
    var onShowPill: () -> Void = {}

    /// The optional Automation row's states.
    let automation: AutomationModel

    init(center: PermissionCenter, flow: OnboardingFlow, automation: AutomationModel = .shared) {
        self.center = center
        self.flow = flow
        self.automation = automation
    }
}

// MARK: Palette

enum Brand {
    static let indigoTop = Color(red: 0.16, green: 0.10, blue: 0.42)
    static let indigoBottom = Color(red: 0.05, green: 0.05, blue: 0.14)
    /// The accent for buttons: brighter than the icon so it reads on dark
    /// and light backgrounds.
    static let accent = LinearGradient(colors: [Color(red: 0.43, green: 0.36, blue: 0.98),
                                                Color(red: 0.30, green: 0.22, blue: 0.82)],
                                       startPoint: .top, endPoint: .bottom)
    static let accentFlat = Color(red: 0.38, green: 0.31, blue: 0.93)
    static let glow = Color(red: 0.45, green: 0.32, blue: 1.0)
}

// MARK: Buttons

struct ProminentCapsule: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 14, weight: .semibold))
            .foregroundStyle(.white)
            .padding(.horizontal, 24)
            .frame(height: 34)
            .background(Capsule().fill(Brand.accent))
            .overlay(Capsule().strokeBorder(.white.opacity(0.18), lineWidth: 0.5))
            .shadow(color: Brand.glow.opacity(enabled ? 0.35 : 0), radius: 8, y: 3)
            .opacity(enabled ? (configuration.isPressed ? 0.85 : 1) : 0.4)
    }
}

struct SmallCapsule: ButtonStyle {
    var prominent = true
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(prominent ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
            .padding(.horizontal, 12)
            .frame(height: 24)
            .background(Capsule().fill(prominent ? AnyShapeStyle(Brand.accent) : AnyShapeStyle(.primary.opacity(0.08))))
            .overlay(Capsule().strokeBorder(.primary.opacity(prominent ? 0 : 0.12), lineWidth: 0.5))
            .opacity(configuration.isPressed ? 0.8 : 1)
    }
}

struct PlainText: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 8)
            .frame(height: 30)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.6 : 1)
    }
}

// MARK: Small pieces

struct Keycap: View {
    let label: String
    var body: some View {
        Text(label)
            .font(.system(size: 12, weight: .semibold, design: .rounded))
            .foregroundStyle(.primary)
            .padding(.horizontal, 8)
            .frame(minWidth: 26, minHeight: 24)
            .background(
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(.primary.opacity(0.07))
                    .shadow(color: .black.opacity(0.18), radius: 0, y: 1))
            .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous)
                .strokeBorder(.primary.opacity(0.16), lineWidth: 0.75))
    }
}

struct Chip: View {
    let text: String
    var body: some View {
        Text(text)
            .font(.system(size: 12, weight: .medium, design: .monospaced))
            .padding(.horizontal, 9)
            .frame(height: 24)
            .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(Brand.accentFlat.opacity(0.14)))
            .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous)
                .strokeBorder(Brand.accentFlat.opacity(0.35), lineWidth: 0.75))
    }
}

struct GrantedPill: View {
    var text = "Granted"
    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "checkmark").font(.system(size: 10, weight: .bold))
            Text(text).font(.system(size: 12, weight: .semibold))
        }
        .foregroundStyle(Color.green)
        .padding(.horizontal, 10)
        .frame(height: 24)
        .background(Capsule().fill(Color.green.opacity(0.14)))
    }
}

/// A miniature of the request pill (Try it).
struct MiniPill: View {
    let mode: Mode
    var body: some View {
        HStack(spacing: 8) {
            ZStack {
                Circle().fill(LinearGradient(colors: [Color(red: 0.42, green: 0.34, blue: 0.95),
                                                      Color(red: 0.20, green: 0.13, blue: 0.55)],
                                             startPoint: .top, endPoint: .bottom))
                Text("R").font(.system(size: 12, weight: .heavy)).foregroundStyle(.white)
            }
            .frame(width: 22, height: 22)
            Text("Ask Reflex").font(.system(size: 14)).foregroundStyle(.secondary)
            Spacer(minLength: 24)
            // As on the real pill: no badge; dry run says so quietly.
            if mode == .dryRun {
                Text("dry run").font(.system(size: 11)).foregroundStyle(.tertiary)
            }
        }
        .padding(.leading, 7).padding(.trailing, 12)
        .frame(width: 240, height: 36)
        .background(Capsule().fill(.background.opacity(0.9)))
        .overlay(Capsule().strokeBorder(.primary.opacity(0.12), lineWidth: 0.75))
        .overlay(Capsule().strokeBorder(.secondary.opacity(mode == .dryRun ? 0.7 : 0),
                                        style: StrokeStyle(lineWidth: 1, dash: [3.5, 3])).padding(1))
        .shadow(color: .black.opacity(0.18), radius: 10, y: 4)
    }
}

/// The hero: the app icon, or an SF Symbol on an indigo squircle.
struct Hero: View {
    let step: OnboardingStep
    let icon: NSImage?
    let mode: Mode

    var body: some View {
        switch step {
        case .welcome:
            if let icon {
                Image(nsImage: icon).resizable().interpolation(.high)
                    .frame(width: 96, height: 96)
                    .shadow(color: Brand.glow.opacity(0.45), radius: 18, y: 8)
            } else {
                symbol("sparkles")
            }
        case .permissions: symbol("lock.shield")
        case .restart: symbol("arrow.clockwise")
        case .tryIt: MiniPill(mode: mode).padding(.vertical, 12)
        case .done: symbol("checkmark.circle.fill")
        }
    }

    private func symbol(_ name: String) -> some View {
        ZStack {
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .fill(LinearGradient(colors: [Color(red: 0.30, green: 0.22, blue: 0.78), Brand.indigoTop],
                                     startPoint: .top, endPoint: .bottom))
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .strokeBorder(.white.opacity(0.14), lineWidth: 0.75)
            Image(systemName: name)
                .font(.system(size: 36, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: 80, height: 80)
        .shadow(color: Brand.glow.opacity(0.4), radius: 16, y: 7)
    }
}

// MARK: Steps

struct PermissionCard: View {
    let p: Permission
    let center: PermissionCenter
    let press: () -> Void

    private var symbol: String {
        switch p {
        case .accessibility: return "accessibility"
        case .inputMonitoring: return "keyboard"
        case .microphone: return "mic.fill"
        }
    }

    private var tint: Color {
        switch p {
        case .accessibility: return Color(red: 0.25, green: 0.48, blue: 0.98)
        case .inputMonitoring: return Color(red: 0.55, green: 0.36, blue: 0.96)
        case .microphone: return Color(red: 0.96, green: 0.45, blue: 0.30)
        }
    }

    private var reason: String {
        switch p {
        case .accessibility: return "Read and act on apps."
        case .inputMonitoring: return "Esc Esc stop key, needed for Real input."
        case .microphone: return "Push-to-talk, processed on this Mac."
        }
    }

    var body: some View {
        HStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 8, style: .continuous).fill(tint.opacity(0.18))
                Image(systemName: symbol).font(.system(size: 15, weight: .semibold)).foregroundStyle(tint)
            }
            .frame(width: 34, height: 34)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(p.name).font(.system(size: 13, weight: .semibold))
                    if p.need == .optional {
                        Text("Optional").font(.system(size: 10, weight: .medium)).foregroundStyle(.secondary)
                            .padding(.horizontal, 6).frame(height: 16)
                            .background(Capsule().fill(.primary.opacity(0.07)))
                    }
                }
                Text(reason).font(.system(size: 12)).foregroundStyle(.secondary)
                    .lineLimit(1).fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            status
        }
        .padding(.horizontal, 12)
        .frame(height: 58)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }

    @ViewBuilder private var status: some View {
        switch center.action(p) {
        case .none: GrantedPill()
        case .relaunch: Button("Reopen", action: press).buttonStyle(SmallCapsule())
        case .prompt: Button("Allow", action: press).buttonStyle(SmallCapsule(prominent: p.need != .optional))
        case .openSettings: Button("Open Settings", action: press).buttonStyle(SmallCapsule(prominent: false))
        }
    }
}

struct OnboardingView: View {
    @ObservedObject var model: OnboardingModel
    var icon: NSImage?
    var solidBackground = false
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            background
            VStack(spacing: 0) {
                Spacer(minLength: 0)
                page
                    .id(model.flow.step)
                    .transition(reduceMotion ? .opacity
                                : .asymmetric(insertion: .opacity.combined(with: .offset(x: 18)),
                                              removal: .opacity.combined(with: .offset(x: -18))))
                Spacer(minLength: 0)
                bottomBar
            }
            .padding(.horizontal, 32)
            .padding(.top, 34)
            .padding(.bottom, 22)
        }
        .frame(width: 520, height: 650)
    }

    // MARK: Background

    @ViewBuilder private var background: some View {
        ZStack {
            if solidBackground {
                (scheme == .dark ? Color(red: 0.11, green: 0.11, blue: 0.13) : Color(red: 0.965, green: 0.96, blue: 0.975))
            } else {
                WindowGlass()
                // A light tint so text stays readable over any desktop.
                (scheme == .dark ? Color.black.opacity(0.18) : Color.white.opacity(0.25))
            }
            RadialGradient(colors: [Brand.glow.opacity(scheme == .dark ? 0.30 : 0.16), .clear],
                           center: UnitPoint(x: 0.5, y: 0.22), startRadius: 0, endRadius: 300)
        }
        .ignoresSafeArea()
    }

    // MARK: Pages

    private var step: OnboardingStep { model.flow.step }

    @ViewBuilder private var page: some View {
        VStack(spacing: 0) {
            Hero(step: step, icon: icon, mode: model.mode)
            Text(title)
                .font(.system(size: 28, weight: .bold, design: .rounded))
                .multilineTextAlignment(.center)
                .padding(.top, 22)
            Text(subtitle)
                .font(.system(size: 14))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .lineSpacing(2)
                .frame(maxWidth: 330)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 8)
            content.padding(.top, 22)
        }
        .frame(maxWidth: .infinity)
    }

    private var title: String {
        switch step {
        case .welcome: return "Welcome to Reflex"
        case .permissions: return "A few permissions"
        case .restart: return "Reopen Reflex"
        case .tryIt: return "Try it"
        case .done: return "You're all set"
        }
    }

    private var subtitle: String {
        switch step {
        case .welcome: return "Type what you want. Reflex does it in the app in front of you."
        case .permissions: return "Reflex asks only for what it uses. You can change these any time."
        case .restart: return "macOS hands new permissions to Reflex only after it reopens."
        case .tryIt: return "Press the shortcut, type a request, press Return."
        case .done: return "Reflex lives in the menu bar. Press \(model.shortcut) whenever you need it."
        }
    }

    @ViewBuilder private var content: some View {
        let _ = model.revision
        switch step {
        case .welcome:
            Text("Runs on this Mac. Nothing is sent anywhere unless you turn on the cloud fallback.")
                .font(.system(size: 11.5))
                .foregroundStyle(.tertiary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 300)
                .fixedSize(horizontal: false, vertical: true)
        case .permissions:
            VStack(spacing: 8) {
                ForEach(model.center.rows, id: \.self) { p in
                    PermissionCard(p: p, center: model.center) { model.onPress(p) }
                }
                // Optional: Continue never waits for it.
                AutomationCard(model: model.automation)
                if model.center.engine == nil {
                    Text("States are Reflex's own checks; the engine has not reported yet.")
                        .font(.system(size: 11)).foregroundStyle(.tertiary)
                        .padding(.top, 2)
                }
            }
            .animation(.easeOut(duration: 0.2), value: model.revision)
        case .restart:
            Button("Quit and Reopen Reflex", action: model.onRelaunch).buttonStyle(ProminentCapsule())
        case .tryIt:
            tryIt
        case .done:
            VStack(spacing: 8) {
                doneRow("menubar.rectangle", "The cat in the menu bar", "Mode, Permissions…, Show onboarding again")
                doneRow("capsule", "The request pill", "Drag it anywhere. Right-click for options")
            }
        }
    }

    private var tryIt: some View {
        VStack(spacing: 14) {
            HStack(spacing: 6) {
                ForEach(keycaps(model.shortcut), id: \.self) { Keycap(label: $0) }
                Text("then type").font(.system(size: 12)).foregroundStyle(.secondary).padding(.horizontal, 4)
                Chip(text: "open calendar")
            }
            Text(model.result.isEmpty ? "The result shows here." : model.result)
                .font(.system(size: 12))
                .foregroundStyle(model.result.isEmpty ? .tertiary : .primary)
                .lineLimit(2)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 380, minHeight: 32)
                .animation(.easeOut(duration: 0.15), value: model.result)
            VStack(spacing: 10) {
                HStack(spacing: 6) {
                    Circle().fill(model.mode == .real ? Color.red : Color.secondary.opacity(0.6))
                        .frame(width: 7, height: 7)
                    Text(model.mode == .real ? "Real input is on" : "Dry run is on: nothing is sent")
                        .font(.system(size: 12, weight: .medium))
                    Spacer()
                    if model.mode != .real {
                        // The user's explicit choice; never the default button.
                        Button("Turn on Real input", action: model.onTurnOnReal)
                            .buttonStyle(SmallCapsule(prominent: false))
                    }
                }
                HStack(spacing: 6) {
                    Text("Stop anytime").font(.system(size: 12)).foregroundStyle(.secondary)
                    Spacer()
                    Keycap(label: "esc")
                    Keycap(label: "esc")
                }
            }
            .padding(12)
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
            .frame(maxWidth: 400)
        }
    }

    private func doneRow(_ symbol: String, _ title: String, _ detail: String) -> some View {
        HStack(spacing: 12) {
            Image(systemName: symbol).font(.system(size: 15, weight: .semibold)).foregroundStyle(Brand.accentFlat)
                .frame(width: 34, height: 34)
                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Brand.accentFlat.opacity(0.15)))
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.system(size: 13, weight: .semibold))
                Text(detail).font(.system(size: 12)).foregroundStyle(.secondary)
            }
            Spacer()
        }
        .padding(.horizontal, 12)
        .frame(height: 54)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }

    /// "⌥Space" -> ["⌥", "Space"].
    private func keycaps(_ s: String) -> [String] {
        var caps: [String] = []
        var rest = Substring(s)
        while let c = rest.first, "⌃⌥⇧⌘".contains(c) {
            caps.append(String(c))
            rest = rest.dropFirst()
        }
        if !rest.isEmpty { caps.append(String(rest)) }
        return caps
    }

    // MARK: Bottom bar

    private var bottomBar: some View {
        let (index, count) = model.flow.progress
        return HStack(spacing: 4) {
            HStack(spacing: 6) {
                ForEach(0..<count, id: \.self) { i in
                    Capsule()
                        .fill(i == index ? AnyShapeStyle(Brand.accentFlat) : AnyShapeStyle(.primary.opacity(0.18)))
                        .frame(width: i == index ? 16 : 6, height: 6)
                }
            }
            .animation(.easeOut(duration: 0.2), value: index)
            .padding(.leading, 4)
            Spacer()
            HStack(spacing: 4) {
                if model.flow.canGoBack {
                    Button("Back", action: model.onBack).buttonStyle(PlainText())
                }
                if model.flow.canSkip {
                    Button("Skip for now", action: model.onSkip).buttonStyle(PlainText())
                }
                Button(model.flow.continueTitle, action: model.onContinue)
                    .buttonStyle(ProminentCapsule())
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.flow.canContinue(model.center))
            }
        }
        .frame(height: 36)
    }
}

/// The window's background: Liquid Glass on macOS 26 and later, vibrancy
/// below.
struct WindowGlass: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        if #available(macOS 26, *) {
            let g = NSGlassEffectView()
            g.style = .regular
            return g
        }
        let fx = NSVisualEffectView()
        fx.material = .underWindowBackground
        fx.blendingMode = .behindWindow
        fx.state = .active
        return fx
    }
    func updateNSView(_ nsView: NSView, context: Context) {}
}
