// Settings' "Planner" and "Custom instructions" groups. The engine owns the
// values (`settings`; each change is one `set_setting`); wording, limits
// and lists are PlannerText, InstructionsText and AppNotesList
// (ReflexShellCore). No key is typed or kept here: the Planner group names
// the Keychain item the engine reads it from and can copy the Terminal
// command that stores one there (it asks for the key itself).

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

/// A one-line text field sent when Return is pressed or it loses focus,
/// only when changed and valid.
struct CommitField: View {
    let title: String
    let value: String
    var valid: (String) -> Bool = { _ in true }
    let commit: (String) -> Void
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 8) {
            Text(title).font(.system(size: 11.5)).foregroundStyle(.secondary).frame(width: 92, alignment: .leading)
            TextField("", text: $draft)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 12))
                .focused($focused)
                .onSubmit(send)
                .onChange(of: focused) { _, on in if !on { send() } }
                .onChange(of: value) { _, v in if !focused { draft = v } }
                .onAppear { draft = value }
                .foregroundStyle(valid(draft) ? Color.primary : Color.red)
        }
    }

    private func send() {
        guard draft != value, valid(draft) else { return }
        commit(draft)
    }
}

/// A card holding several controls, like the settings rows.
struct SettingsCard<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 8) { content }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }
}

struct PlannerSection: View {
    let settings: EngineSettings?
    let change: (SettingChange) -> Void

    var body: some View {
        let provider = settings?.fallbackProvider
        SettingsSection(title: PlannerText.title) {
            SettingsRow(symbol: "list.bullet.rectangle", tint: Color(red: 0.55, green: 0.42, blue: 0.95),
                        title: "Who plans steps", detail: PlannerText.detail) {
                Picker("", selection: Binding(get: { provider ?? .none }, set: { change(.fallbackProvider($0)) })) {
                    ForEach(FallbackProvider.allCases, id: \.self) { Text(PlannerText.name($0)).tag($0) }
                }
                .pickerStyle(.menu).labelsHidden().frame(maxWidth: 200)
                .disabled(provider == nil)
            }
            if provider == .openaiCompatible, let o = settings?.openai {
                SettingsCard {
                    if !o.builtIn {
                        Text(PlannerText.notBuiltIn).font(.system(size: 11.5)).foregroundStyle(.orange)
                    }
                    HStack(spacing: 6) {
                        Image(systemName: o.local ? "laptopcomputer" : "cloud")
                            .foregroundStyle(o.local ? Color.green : Color.blue)
                        Text(PlannerText.location(o)).font(.system(size: 12, weight: .semibold))
                    }
                    CommitField(title: "Name", value: o.label, valid: PlannerText.isOneLine) { change(.openaiLabel($0)) }
                    CommitField(title: "Server URL", value: o.baseURL, valid: PlannerText.isOneLine) { change(.openaiBaseURL($0)) }
                    CommitField(title: "Model", value: o.model, valid: PlannerText.isOneLine) { change(.openaiModel($0)) }
                    HStack(spacing: 8) {
                        Text("Answers as").font(.system(size: 11.5)).foregroundStyle(.secondary)
                            .frame(width: 92, alignment: .leading)
                        Picker("", selection: Binding(get: { o.output }, set: { change(.openaiOutput($0)) })) {
                            Text("Lines").tag(OpenAIOutput.lines)
                            Text("Tools").tag(OpenAIOutput.tools)
                        }
                        .pickerStyle(.segmented).labelsHidden().fixedSize()
                    }
                    CommitField(title: "$ / M in", value: PlannerText.priceText(o.inputUsdPerMtok),
                                valid: { PlannerText.price($0) != nil }) { t in
                        if let p = PlannerText.price(t) { change(.openaiInputPrice(p)) }
                    }
                    CommitField(title: "$ / M out", value: PlannerText.priceText(o.outputUsdPerMtok),
                                valid: { PlannerText.price($0) != nil }) { t in
                        if let p = PlannerText.price(t) { change(.openaiOutputPrice(p)) }
                    }
                    if !o.local {
                        Text(PlannerText.pricesNeeded).font(.system(size: 11)).foregroundStyle(.secondary)
                    }
                    KeyHint(provider: .openaiCompatible, server: o)
                }
            } else if provider == .anthropic {
                SettingsCard { KeyHint(provider: .anthropic, server: nil) }
            }
        }
    }
}

/// Which Keychain item holds the key, with the Terminal command that
/// stores one there (copied, never run).
struct KeyHint: View {
    let provider: FallbackProvider
    let server: OpenAIServer?
    @State private var copied = false

    var body: some View {
        if let hint = PlannerText.keyHint(provider: provider, server: server) {
            let account = provider == .anthropic ? OpenAIServer.anthropicAccount : (server?.keyAccount ?? "")
            let needsKey = !(server?.local ?? false) && !account.isEmpty
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: needsKey ? "key" : "checkmark.seal").foregroundStyle(.secondary)
                Text(hint).font(.system(size: 11.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 4)
                if needsKey {
                    Button(copied ? "Copied" : "Copy command") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(PlannerText.keyCommand(account: account), forType: .string)
                        copied = true
                    }
                    .buttonStyle(SmallCapsule(prominent: false))
                    .help("Copies the Terminal command that stores the key in the Keychain. Terminal asks for the key; it is never typed here.")
                }
            }
        }
    }
}

struct InstructionsSection: View {
    let settings: EngineSettings?
    let runningApps: [NoteableApp]
    let ownBundleId: String?
    let appName: (String) -> String?
    let change: (SettingChange) -> Void
    @State private var draft = ""
    @State private var loaded: String?
    @State private var pick = ""
    @State private var note = ""

    var body: some View {
        let current = settings?.instructions
        let notes = AppNotesList.rows(settings?.appNotes, name: appName)
        let choices = AppNotesList.choices(running: runningApps, own: ownBundleId, noted: Set(notes.map(\.bundleId)))
        SettingsSection(title: "Custom instructions",
                        note: current == nil ? "This engine does not take custom instructions." : nil) {
            SettingsCard {
                Text(InstructionsText.detail).font(.system(size: 11.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                TextEditor(text: $draft)
                    .font(.system(size: 12))
                    .frame(height: 76)
                    .scrollContentBackground(.hidden)
                    .padding(4)
                    .background(RoundedRectangle(cornerRadius: 8).fill(.primary.opacity(0.05)))
                    .disabled(current == nil)
                HStack {
                    Text(InstructionsText.counter(draft)).font(.system(size: 11).monospacedDigit())
                        .foregroundStyle(InstructionsText.fits(draft) ? AnyShapeStyle(.secondary) : AnyShapeStyle(Color.red))
                    Spacer()
                    let unchanged = draft == (current ?? "")
                    let canSave = current != nil && !unchanged && InstructionsText.fits(draft)
                    // The capsule style does not dim itself when disabled.
                    Button("Revert") { draft = current ?? "" }
                        .buttonStyle(SmallCapsule(prominent: false))
                        .disabled(unchanged).opacity(unchanged ? 0.4 : 1)
                    Button("Save") { change(.instructions(draft)) }
                        .buttonStyle(SmallCapsule(prominent: true))
                        .disabled(!canSave).opacity(canSave ? 1 : 0.4)
                }
            }
            .onAppear { sync(current) }
            .onChange(of: current) { _, v in sync(v) }
            SettingsCard {
                Text("Notes for one app").font(.system(size: 13, weight: .semibold))
                Text(InstructionsText.notesDetail).font(.system(size: 11.5)).foregroundStyle(.secondary)
                ForEach(notes) { n in
                    HStack(alignment: .top, spacing: 8) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(n.name).font(.system(size: 12, weight: .semibold))
                            Text(n.text).font(.system(size: 11.5)).foregroundStyle(.secondary).lineLimit(2)
                        }
                        Spacer(minLength: 4)
                        Button("Remove") { change(.appNote(bundleId: n.bundleId, text: "")) }
                            .buttonStyle(SmallCapsule(prominent: false))
                    }
                }
                HStack(spacing: 8) {
                    Picker("", selection: $pick) {
                        Text("Choose an app…").tag("")
                        ForEach(choices) { Text($0.name).tag($0.bundleId) }
                    }
                    .pickerStyle(.menu).labelsHidden().frame(width: 150)
                    TextField("Note", text: $note).textFieldStyle(.roundedBorder).font(.system(size: 12))
                    Button("Add") {
                        change(.appNote(bundleId: pick, text: note))
                        pick = ""
                        note = ""
                    }
                    .buttonStyle(SmallCapsule(prominent: true))
                    .disabled(!canAdd).opacity(canAdd ? 1 : 0.4)
                }
                if !note.isEmpty {
                    Text(InstructionsText.counter(note)).font(.system(size: 11).monospacedDigit())
                        .foregroundStyle(InstructionsText.fits(note) ? AnyShapeStyle(.secondary) : AnyShapeStyle(Color.red))
                }
            }
            SettingsRow(symbol: "clock.arrow.circlepath", tint: Color(red: 0.45, green: 0.50, blue: 0.95),
                        title: InstructionsText.planMemoryTitle, detail: InstructionsText.planMemoryDetail) {
                Toggle("", isOn: Binding(get: { settings?.planMemory ?? false }, set: { change(.planMemory($0)) }))
                    .toggleStyle(.switch).labelsHidden()
                    .disabled(settings?.planMemory == nil)
            }
        }
    }

    private var canAdd: Bool {
        settings?.appNotes != nil && !pick.isEmpty && !note.isEmpty && InstructionsText.fits(note)
    }

    /// Takes the engine's text, unless the user has unsaved edits.
    private func sync(_ v: String?) {
        if loaded == nil || draft == (loaded ?? "") { draft = v ?? "" }
        loaded = v
    }
}

enum RunningApps {
    /// The regular apps running now (a Dock icon), by bundle id and name.
    static func list() -> [NoteableApp] {
        NSWorkspace.shared.runningApplications.compactMap { a in
            guard a.activationPolicy == .regular, let b = a.bundleIdentifier else { return nil }
            return NoteableApp(bundleId: b, name: a.localizedName ?? b)
        }
    }

    /// An installed app's name for a bundle id.
    static func name(_ bundleId: String) -> String? {
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleId) else { return nil }
        return FileManager.default.displayName(atPath: url.path).replacingOccurrences(of: ".app", with: "")
    }
}
