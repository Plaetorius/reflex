// The Automation row, in onboarding's permission step and in Settings ›
// Permissions: each app Reflex sends Apple Events to (System Events,
// Finder) with its consent and a button: Allow (the system prompt, only on
// this click), or Open System Settings when it was refused. Optional: it
// never blocks onboarding. States and wording are in ReflexShellCore
// (AutomationRow); the engine reads them (`check_automation`, on window
// focus, never prompting).

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

/// The targets' states, shared by onboarding and Settings.
final class AutomationModel: ObservableObject {
    static let shared = AutomationModel()

    /// The engine's last answer; nil until it answers.
    @Published var answer: [AutomationTarget]?
    /// The engine could not ask (an older engine, or no prompt here yet).
    @Published var cannotAsk = false

    /// Allow pressed for a bundle id: send `request_automation`.
    var onAllow: (String) -> Void = { _ in }

    var targets: [AutomationTarget] { AutomationRow.targets(answer) }

    func openSettings() {
        if let url = URL(string: AutomationRow.settingsURL) { NSWorkspace.shared.open(url) }
    }
}

struct AutomationCard: View {
    @ObservedObject var model: AutomationModel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(Color(red: 0.20, green: 0.62, blue: 0.55).opacity(0.18))
                    Image(systemName: "gearshape.2.fill").font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(Color(red: 0.20, green: 0.62, blue: 0.55))
                }
                .frame(width: 34, height: 34)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(AutomationRow.title).font(.system(size: 13, weight: .semibold))
                        Text("Optional").font(.system(size: 10, weight: .medium)).foregroundStyle(.secondary)
                            .padding(.horizontal, 6).frame(height: 16)
                            .background(Capsule().fill(.primary.opacity(0.07)))
                    }
                    Text(AutomationRow.help).font(.system(size: 12)).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }
            ForEach(model.targets, id: \.bundleId) { t in
                HStack(spacing: 8) {
                    Text(t.name).font(.system(size: 12, weight: .medium))
                    Spacer(minLength: 8)
                    Text(AutomationRow.label(t.state)).font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                    switch AutomationRow.action(t.state, canAsk: !model.cannotAsk) {
                    case .none:
                        Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                            .font(.system(size: 14))
                    case .allow:
                        Button("Allow") { model.onAllow(t.bundleId) }
                            .buttonStyle(SmallCapsule(prominent: false))
                    case .openSettings:
                        Button("Open System Settings") { model.openSettings() }
                            .buttonStyle(SmallCapsule(prominent: false))
                    }
                }
                .padding(.leading, 46)
                .frame(minHeight: 24)
            }
            if model.cannotAsk {
                Text(AutomationRow.cannotAsk).font(.system(size: 11)).foregroundStyle(.tertiary)
                    .padding(.leading, 46)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }
}
