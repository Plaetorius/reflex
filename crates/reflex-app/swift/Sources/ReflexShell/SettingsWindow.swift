// The Settings window: mode, launch at login, Reflex's yarn ball and
// animations (Swift-side, UserDefaults: MotionPrefs), the engine's settings
// (`get_settings` / `set_setting`, answered by `settings`) and the
// permissions. The look follows the onboarding (glass, the indigo glow,
// rounded cards); the permission rows are the onboarding's PermissionCard
// over the same PermissionCenter. State and wording are in ReflexShellCore
// (EngineSettingsSession, SettingsText, LoginItemState); this file draws
// them and forwards changes.
//
// Real input is never switched on here directly: choosing it goes through
// the menu's path (permission check, stays dry without them).

import AppKit
import AVFoundation
import ReflexProtocol
import ReflexShellCore
import ServiceManagement
import SwiftUI

/// Launch at login through SMAppService (the main app). Only from
/// Reflex.app: run from the build folder, it reports not found.
enum LoginItem {
    static var state: LoginItemState {
        guard Bundle.main.bundleURL.pathExtension == "app" else { return .notFound }
        switch SMAppService.mainApp.status {
        case .enabled: return .enabled
        case .requiresApproval: return .requiresApproval
        case .notRegistered: return .notRegistered
        case .notFound: return .notFound
        @unknown default: return .notFound
        }
    }

    /// Registers or unregisters. Returns the error to show, or nil.
    static func set(_ on: Bool) -> String? {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            return nil
        } catch {
            return error.localizedDescription
        }
    }
}

final class SettingsModel: ObservableObject {
    let center: PermissionCenter
    @Published var mode: Mode = .dryRun
    @Published var session = EngineSettingsSession()
    @Published var loginItem: LoginItemState = .notFound
    @Published var loginError: String?
    /// Bumped when a permission state changes.
    @Published var revision = 0
    /// The time the availability is judged at (a timer moves it).
    @Published var now = Date()
    /// Reflex's yarn ball and the animations, kept on this Mac; the yarn
    /// ball's toggle is also told to the engine (it reads no target frames
    /// when off).
    @Published var motion = MotionPrefs(defaults: .standard) {
        didSet {
            guard motion != oldValue else { return }
            motion.save(to: .standard)
            if let c = motion.engineChange(from: oldValue) { onEngineMotion(c) }
            if motion.readAloud != oldValue.readAloud { onReadAloud(motion.readAloud) }
        }
    }
    /// "Read replies aloud" changed (off stops a reply being read).
    var onReadAloud: (Bool) -> Void = { _ in }
    /// The yarn-ball toggle changed: tell the engine.
    var onEngineMotion: (SettingChange) -> Void = { _ in }

    var onChooseMode: (Mode) -> Void = { _ in }
    var onChange: (SettingChange) -> Void = { _ in }
    var onPress: (Permission) -> Void = { _ in }
    /// "Forget" on a remembered preference: the typed request to send.
    var onForget: (ShellMessage) -> Void = { _ in }
    /// Voice practice… next to the recordings count.
    var onPractice: () -> Void = {}
    /// Preview the yarn ball (shell only: no engine, no app, no input).
    var onPreviewYarn: () -> Void = {}
    /// Preview "draw around": a loop round a made-up frame (shell only).
    var onPreviewCircle: () -> Void = {}

    /// The optional Automation row's states.
    let automation: AutomationModel

    /// "Microphone": the input devices listed now (MicMenu's items need
    /// the choice too), and the last choice kept on this Mac.
    /// The running apps a note can be added for (read when the window
    /// opens).
    @Published var runningApps: [NoteableApp] = []
    /// The engine says hands-free listening is on now.
    @Published var listeningNow = false
    /// "Where data can go", from the engine's `destinations`; nil before.
    @Published var destinations: [Destination]?
    @Published private(set) var listedDevices: [any AudioInputDevice] = []
    @Published var rememberedMic: String? = UserDefaults.standard.string(forKey: MicMenu.defaultsKey)
    let micSource: AudioInputSource

    /// Lists the input devices again (opens no microphone).
    func refreshMicrophones() {
        listedDevices = micSource.inputDevices()
    }

    /// The popup's items for the choice shown.
    func micChoices(selected: String) -> [MicChoice] {
        MicMenu.choices(devices: listedDevices, selected: selected)
    }

    /// A microphone chosen: kept on this Mac and sent to the engine.
    func chooseMic(_ id: String) {
        rememberedMic = id
        UserDefaults.standard.set(id, forKey: MicMenu.defaultsKey)
        onChange(.micDevice(id))
    }

    init(center: PermissionCenter, automation: AutomationModel = .shared,
         micSource: AudioInputSource = SystemMicrophones()) {
        self.center = center
        self.automation = automation
        self.micSource = micSource
    }
}

final class SettingsWindow: NSObject, NSWindowDelegate {
    private let model: SettingsModel
    private let window: NSWindow
    private var timer: Timer?

    /// Every second while open: the shell asks the engine to re-check its
    /// permissions.
    var onTick: () -> Void = {}
    /// The window wants the engine's settings (on open, and when a new
    /// engine is up while it is open).
    var onAsk: () -> Void = {}
    var onChooseMode: (Mode) -> Void {
        get { model.onChooseMode }
        set { model.onChooseMode = newValue }
    }
    var onChange: (SettingChange) -> Void = { _ in }
    var onForget: (ShellMessage) -> Void {
        get { model.onForget }
        set { model.onForget = newValue }
    }
    var onPractice: () -> Void {
        get { model.onPractice }
        set { model.onPractice = newValue }
    }
    var onPreviewYarn: () -> Void {
        get { model.onPreviewYarn }
        set { model.onPreviewYarn = newValue }
    }
    var onPreviewCircle: () -> Void {
        get { model.onPreviewCircle }
        set { model.onPreviewCircle = newValue }
    }
    var onReadAloud: (Bool) -> Void {
        get { model.onReadAloud }
        set { model.onReadAloud = newValue }
    }
    var onPress: (Permission) -> Void {
        get { model.onPress }
        set { model.onPress = newValue }
    }
    var mode: Mode {
        get { model.mode }
        set { model.mode = newValue }
    }

    init(center: PermissionCenter) {
        model = SettingsModel(center: center)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 520, height: 640),
            styleMask: [.titled, .closable, .fullSizeContentView], backing: .buffered, defer: true)
        super.init()
        window.title = "Reflex Settings"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.standardWindowButton(.miniaturizeButton)?.isHidden = true
        window.standardWindowButton(.zoomButton)?.isHidden = true
        if #available(macOS 26, *) {
            window.isOpaque = false
            window.backgroundColor = .clear
        }
        window.delegate = self
        model.onEngineMotion = { [weak self] c in self?.onChange(c) }
        model.onChange = { [weak self] c in
            guard let self else { return }
            self.model.session.changed(c, at: Date())
            self.onChange(c)
        }
        let host = NSHostingView(rootView: SettingsView(model: model, toggleLogin: { [weak self] on in
            self?.setLogin(on)
        }))
        host.frame = NSRect(x: 0, y: 0, width: 520, height: 640)
        window.contentView = host
        // A microphone plugged in or out: list again.
        for name in [AVCaptureDevice.wasConnectedNotification, AVCaptureDevice.wasDisconnectedNotification] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                guard let self, self.window.isVisible else { return }
                self.model.refreshMicrophones()
            }
        }
    }

    var isShown: Bool { window.isVisible }

    func show() {
        refresh()
        NSApp.activate()
        if !window.isVisible { window.center() }
        window.makeKeyAndOrderFront(nil)
        startTimer()
        ask()
    }

    /// The engine started or stopped.
    func setEngineUp(_ up: Bool) {
        model.session.setEngineUp(up)
        if up && window.isVisible { ask() }
    }

    /// The engine's `settings` message.
    func received(_ s: EngineSettings) { model.session.received(s) }

    /// The engine refused a settings message (an older engine).
    func refused() { model.session.refused() }

    /// A setting changed from elsewhere (the menu's "Mute microphone"):
    /// shown until the engine answers.
    func changedElsewhere(_ c: SettingChange) { model.session.changed(c, at: Date()) }

    /// The engine's `listening`.
    func setListening(_ on: Bool) { model.listeningNow = on }

    /// The engine's `destinations`.
    func setDestinations(_ d: [Destination]) { model.destinations = d }

    /// A permission state changed elsewhere.
    func permissionsChanged() { model.revision += 1 }

    private func ask() {
        guard model.session.engineUp else { return }
        model.session.asked(at: Date())
        onAsk()
    }

    private func setLogin(_ on: Bool) {
        model.loginError = LoginItem.set(on)
        model.loginItem = LoginItem.state
    }

    private func refresh() {
        model.motion = MotionPrefs(defaults: .standard)
        model.center.refresh()
        model.loginItem = LoginItem.state
        model.refreshMicrophones()
        model.runningApps = RunningApps.list()
        model.now = Date()
        model.revision += 1
    }

    private func startTimer() {
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.tick() }
    }

    private func tick() {
        onTick()
        let now = Date()
        model.session.tick(now: now)
        model.now = now
        model.loginItem = LoginItem.state
        if model.center.refresh() { model.revision += 1 }
    }

    /// The window came to the front: re-read Automation (never prompts).
    var onFocus: () -> Void = {}
    func windowDidBecomeKey(_ notification: Notification) { onFocus() }

    func windowWillClose(_ notification: Notification) {
        timer?.invalidate()
        timer = nil
    }
}

// MARK: View

struct SettingsView: View {
    @ObservedObject var model: SettingsModel
    var toggleLogin: (Bool) -> Void
    var solidBackground = false
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        ZStack {
            background
            // Offscreen renders draw no scroll view content: a plain stack.
            if solidBackground {
                content.frame(maxHeight: .infinity, alignment: .top)
            } else {
                ScrollView { content }
            }
        }
        .frame(width: 520, height: 640)
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Settings")
                .font(.system(size: 26, weight: .bold, design: .rounded))
                .padding(.top, 6)
            general
            engine
            PlannerSection(settings: engineValues, change: { model.onChange($0) })
            InstructionsSection(settings: engineValues, runningApps: model.runningApps,
                                ownBundleId: Bundle.main.bundleIdentifier, appName: RunningApps.name,
                                change: { model.onChange($0) })
            PreferencesSection(preferences: engineValues?.preferences, engineKnown: engineValues != nil,
                               appName: RunningApps.name, forget: { model.onForget($0) })
            DestinationsSection(items: model.destinations)
            permissions
        }
        .padding(.horizontal, 28)
        .padding(.top, 34)
        .padding(.bottom, 24)
    }

    /// The engine's values shown now, or nil until it answers.
    private var engineValues: EngineSettings? {
        if case .ready(let s) = model.session.availability(now: model.now) { return s }
        return nil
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
                           center: UnitPoint(x: 0.5, y: 0.0), startRadius: 0, endRadius: 320)
        }
        .ignoresSafeArea()
    }

    // MARK: General

    private var general: some View {
        SettingsSection(title: "General") {
            SettingsRow(symbol: model.mode == .real ? "bolt.fill" : "eye", tint: model.mode == .real ? .red : Brand.accentFlat,
                        title: "Mode",
                        detail: model.mode == .real ? "Real input: Reflex acts. Esc Esc stops."
                                                    : "Dry run: Reflex says what it would do; nothing is sent.") {
                Picker("", selection: Binding(get: { model.mode }, set: { model.onChooseMode($0) })) {
                    Text("Dry run").tag(Mode.dryRun)
                    Text("Real").tag(Mode.real)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 140)
            }
            SettingsRow(symbol: "power", tint: Color(red: 0.25, green: 0.62, blue: 0.40), title: "Launch at login",
                        detail: model.loginError ?? model.loginItem.note ?? "Start Reflex when you log in.") {
                HStack(spacing: 6) {
                    if model.loginItem == .requiresApproval {
                        Button("Open Login Items") { SMAppService.openSystemSettingsLoginItems() }
                            .buttonStyle(SmallCapsule(prominent: false))
                    }
                    Toggle("", isOn: Binding(get: { model.loginItem.isOn }, set: { toggleLogin($0) }))
                        .toggleStyle(.switch).labelsHidden()
                        .disabled(model.loginItem == .notFound)
                }
            }
            YarnBallRow(on: $model.motion.showCursor, preview: { model.onPreviewYarn() },
                        previewCircle: { model.onPreviewCircle() })
            SettingsRow(symbol: "face.smiling", tint: Color(red: 0.62, green: 0.52, blue: 0.98), title: "Show Reflex's face",
                        detail: "A small face in the pill that shows what Reflex is doing.") {
                Toggle("", isOn: $model.motion.showFace).toggleStyle(.switch).labelsHidden()
            }
            ReadAloudRow(on: $model.motion.readAloud)
            SettingsRow(symbol: "sparkles", tint: Color(red: 0.85, green: 0.45, blue: 0.85), title: "Reduce animations",
                        detail: "Fades instead of motion. Also follows the system's Reduce Motion.") {
                Toggle("", isOn: $model.motion.reduceAnimations).toggleStyle(.switch).labelsHidden()
            }
        }
    }

    // MARK: Engine

    private var engine: some View {
        let availability = model.session.availability(now: model.now)
        let s: EngineSettings? = { if case .ready(let s) = availability { return s } else { return nil } }()
        let enabled = s != nil
        return SettingsSection(title: "Requests", note: model.session.note(now: model.now)) {
            SpeedRow(mode: s?.speedMode, choose: { model.onChange(.speedMode($0)) })
            BackgroundRow(on: s?.backgroundMode, set: { model.onChange(.backgroundMode($0)) })
            MicrophoneRow(model: model, engineValue: s?.micDevice, enabled: enabled)
            SettingsRow(symbol: "mic.slash", tint: Color(red: 0.90, green: 0.30, blue: 0.30),
                        title: SettingsText.muteTitle, detail: SettingsText.muteDetail) {
                toggle(s?.micMuted) { .micMuted($0) }
            }
            HandsFreeRow(on: s?.handsFree, listening: model.listeningNow, muted: s?.micMuted ?? false,
                         set: { model.onChange(.handsFree($0)) })
            SettingsRow(symbol: "hand.point.up.left", tint: Color(red: 0.95, green: 0.55, blue: 0.25),
                        title: "Show me before acting", detail: SettingsText.showMeDetail) {
                toggle(s?.showMe) { .showMe($0) }
            }
            SettingsRow(symbol: "ear", tint: Color(red: 0.40, green: 0.70, blue: 0.45),
                        title: "Learn the sound of my short commands", detail: SettingsText.soundMatchDetail) {
                toggle(s?.soundMatchEnabled) { .soundMatchEnabled($0) }
            }
            SettingsRow(symbol: "forward", tint: Color(red: 0.30, green: 0.55, blue: 0.90),
                        title: "Start before I finish speaking", detail: SettingsText.actEarlyDetail) {
                toggle(s?.actEarly) { .actEarly($0) }
            }
            SettingsRow(symbol: "checkmark.circle", tint: Color(red: 0.25, green: 0.62, blue: 0.40),
                        title: SettingsText.pickAutoRunTitle, detail: SettingsText.pickAutoRunDetail) {
                toggle(s?.pickAutoRun) { .pickAutoRun($0) }
            }
            // Only in a build with on-screen text reading: absent otherwise.
            if s?.ocrLocate != nil {
                SettingsRow(symbol: "text.viewfinder", tint: Color(red: 0.35, green: 0.50, blue: 0.85),
                            title: SettingsText.ocrLocateTitle, detail: SettingsText.ocrLocateDetail) {
                    toggle(s?.ocrLocate) { .ocrLocate($0) }
                }
            }
            SettingsRow(symbol: "waveform", tint: Color(red: 0.96, green: 0.45, blue: 0.30),
                        title: "Keep my voice recordings on this Mac",
                        detail: SettingsText.recordings(s?.recordings)) {
                HStack(spacing: 8) {
                    Button("Practice…") { model.onPractice() }
                        .buttonStyle(SmallCapsule(prominent: false))
                        .help("Read a few phrases so Reflex hears you better. Saved on this Mac only.")
                    toggle(s?.keepAudio) { .keepAudio($0) }
                }
            }
            SettingsRow(symbol: "text.alignleft", tint: Brand.accentFlat, title: "Log request text",
                        detail: "What you said or typed, in the request log on this Mac. Off: only what ran and how it went.") {
                toggle(s?.logText) { .logText($0) }
            }
            SettingsRow(symbol: "filemenu.and.selection", tint: Color(red: 0.25, green: 0.48, blue: 0.98),
                        title: "Menu commands for every app",
                        detail: "Requests reach any app through its menu bar, read on this Mac.") {
                toggle(s?.menusEnabled) { .menusEnabled($0) }
            }
            SettingsRow(symbol: "cloud", tint: Color(red: 0.30, green: 0.62, blue: 0.90),
                        title: "Cloud fallback for unknown requests",
                        detail: [
                            "Sends only the request text and your routine names. Budgets apply.",
                            s.flatMap { SettingsText.spend(today: $0.spendTodayUsd, month: $0.spendMonthUsd) },
                        ].compactMap { $0 }.joined(separator: " ")) {
                toggle(s?.fallbackEnabled) { .fallbackEnabled($0) }
            }
            SettingsRow(symbol: "graduationcap", tint: Color(red: 0.55, green: 0.42, blue: 0.95),
                        title: "Learn new commands from what I ask (uses the cloud model)",
                        detail: SettingsText.learnDetail) {
                toggle(s?.learnEnabled) { .learnEnabled($0) }
            }
            SettingsRow(symbol: "cpu", tint: Color(red: 0.35, green: 0.60, blue: 0.55),
                        title: "Local decision model",
                        detail: SettingsText.tier2Detail) {
                toggle(s?.tier2Enabled) { .tier2Enabled($0) }
            }
            SettingsRow(symbol: "timer", tint: Color(red: 0.90, green: 0.62, blue: 0.20),
                        title: "Confirm countdown",
                        detail: "The shortest wait of a confirmation. Running out cancels.") {
                HStack(spacing: 6) {
                    Text(s.map { SettingsText.countdown($0.confirmCountdownMs) } ?? "—")
                        .font(.system(size: 12, weight: .medium).monospacedDigit())
                        .foregroundStyle(.secondary)
                    Stepper("", value: Binding(
                        get: { s.map { SettingsText.countdownSeconds($0.confirmCountdownMs) } ?? 15 },
                        set: { model.onChange(.confirmCountdownMs(SettingsText.countdownMs($0))) }),
                            in: SettingsText.countdownRange)
                        .labelsHidden()
                }
                .disabled(!enabled)
            }
        }
    }

    private func toggle(_ value: Bool?, _ change: @escaping (Bool) -> SettingChange) -> some View {
        Toggle("", isOn: Binding(get: { value ?? false }, set: { model.onChange(change($0)) }))
            .toggleStyle(.switch)
            .labelsHidden()
            .disabled(value == nil)
    }

    // MARK: Permissions

    private var permissions: some View {
        let _ = model.revision
        return SettingsSection(title: "Permissions",
                               note: model.center.engine == nil
                                   ? "States are Reflex's own checks; the engine has not reported yet." : nil) {
            ForEach(model.center.rows, id: \.self) { p in
                PermissionCard(p: p, center: model.center) { model.onPress(p) }
            }
            AutomationCard(model: model.automation)
        }
    }
}

/// A titled group of rows, with an optional note under it.
struct SettingsSection<Content: View>: View {
    let title: String
    var note: String? = nil
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title.uppercased())
                .font(.system(size: 11, weight: .semibold)).kerning(0.5)
                .foregroundStyle(.secondary)
                .padding(.leading, 4)
            VStack(spacing: 8) { content }
            if let note {
                Text(note).font(.system(size: 11)).foregroundStyle(.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 4)
            }
        }
    }
}

/// "Read replies aloud": Swift-side, off by default. Replies are spoken
/// with a voice on this Mac, only those the engine marks to be spoken.
struct ReadAloudRow: View {
    @Binding var on: Bool

    var body: some View {
        SettingsRow(symbol: "speaker.wave.2.fill", tint: Color(red: 0.20, green: 0.66, blue: 0.62),
                    title: "Read replies aloud",
                    detail: "Answers are spoken with this Mac's own voice; nothing leaves this Mac. "
                        + "The microphone stays closed while Reflex speaks, and the talk key stops it.") {
            Toggle("", isOn: $on).toggleStyle(.switch).labelsHidden()
        }
    }
}

/// "Hands-free listening", sent as `hands_free`, with a listening dot while
/// the engine says it listens.
struct HandsFreeRow: View {
    let on: Bool?
    let listening: Bool
    let muted: Bool
    let set: (Bool) -> Void

    var body: some View {
        SettingsRow(symbol: "waveform", tint: Color(red: 0.20, green: 0.70, blue: 0.45),
                    title: "Hands-free listening",
                    detail: SettingsText.handsFree(listening: listening && on == true, muted: muted && on == true)) {
            HStack(spacing: 8) {
                if listening && on == true && !muted {
                    HStack(spacing: 4) {
                        Circle().fill(Color.green).frame(width: 7, height: 7)
                        Text("Listening").font(.system(size: 11, weight: .semibold)).foregroundStyle(.green)
                    }
                    .fixedSize()
                    .accessibilityElement(children: .combine)
                }
                Toggle("", isOn: Binding(get: { on ?? false }, set: { set($0) }))
                    .toggleStyle(.switch).labelsHidden()
                    .disabled(on == nil)
            }
        }
    }
}

/// "Preferences Reflex remembers": read only, from `settings`; Forget sends
/// a typed "forget that …", the same request the user could type.
struct PreferencesSection: View {
    let preferences: RememberedPreferences?
    let engineKnown: Bool
    let appName: (String) -> String?
    let forget: (ShellMessage) -> Void

    var body: some View {
        let list = PreferencesList.rows(preferences, appName: appName)
        SettingsSection(title: SettingsText.preferencesTitle,
                        note: !engineKnown ? nil
                            : preferences == nil ? SettingsText.preferencesUnknown
                            : list.isEmpty ? SettingsText.preferencesEmpty : nil) {
            ForEach(list) { p in
                HStack(spacing: 10) {
                    Image(systemName: p.kind == .nickname ? "character.bubble"
                                      : p.kind == .defaultApp ? "app.badge.checkmark" : "heart.text.square")
                        .foregroundStyle(Color(red: 0.85, green: 0.45, blue: 0.55))
                    Text(p.text).font(.system(size: 12.5)).fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    Button("Forget") { forget(p.forget) }
                        .buttonStyle(SmallCapsule(prominent: false))
                        .help(forgetHelp(p.forget))
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(.primary.opacity(0.05)))
            }
        }
    }
}

private func forgetHelp(_ m: ShellMessage) -> String {
    if case .typed(let t) = m { return "Sends \u{201C}\(t)\u{201D}, as if you typed it." }
    return "Forget this."
}

/// "Where data can go": read only, from the engine's `destinations`.
struct DestinationsSection: View {
    let items: [Destination]?

    var body: some View {
        SettingsSection(title: DestinationsText.title, note: items == nil ? DestinationsText.unknown : nil) {
            if let items, items.isEmpty {
                SettingsRow(symbol: "lock.laptopcomputer", tint: Color(red: 0.25, green: 0.62, blue: 0.40),
                            title: DestinationsText.empty, detail: "The engine reports no place it sends data to.") {
                    EmptyView()
                }
            }
            ForEach(Array((items ?? []).enumerated()), id: \.offset) { _, d in
                let row = DestinationsText.row(d)
                SettingsRow(symbol: d.local ? "laptopcomputer" : "network",
                            tint: d.local ? Color(red: 0.25, green: 0.62, blue: 0.40) : Color(red: 0.30, green: 0.55, blue: 0.90),
                            title: row.title, detail: row.detail) {
                    EmptyView()
                }
            }
        }
    }
}

/// "Microphone": System default first, then the input devices; sent as
/// `mic_device` (the device's unique id, "" for the system default).
/// Disabled until the engine answers, as the other engine settings are.
struct MicrophoneRow: View {
    @ObservedObject var model: SettingsModel
    let engineValue: String?
    let enabled: Bool

    var body: some View {
        let selected = MicMenu.shown(engine: engineValue, remembered: model.rememberedMic)
        let choices = model.micChoices(selected: selected)
        SettingsRow(symbol: "mic", tint: Color(red: 0.90, green: 0.35, blue: 0.45), title: "Microphone",
                    detail: MicMenu.detail) {
            Picker("", selection: Binding(get: { selected }, set: { model.chooseMic($0) })) {
                ForEach(choices) { c in
                    Text(c.title).foregroundStyle(c.available ? .primary : .secondary).tag(c.id)
                }
            }
            .pickerStyle(.menu)
            .labelsHidden()
            .frame(maxWidth: 180)
            .disabled(!enabled)
        }
    }
}

/// "Action speed": Deliberate, Balanced (the default) or Fast, sent as
/// `speed_mode`. The picker sits under the text (three choices do not fit
/// beside it). Disabled until the engine reports a mode.
struct SpeedRow: View {
    let mode: SpeedMode?
    let choose: (SpeedMode) -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color(red: 0.95, green: 0.55, blue: 0.20).opacity(0.18))
                Image(systemName: "gauge.with.dots.needle.67percent").font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(Color(red: 0.95, green: 0.55, blue: 0.20))
            }
            .frame(width: 34, height: 34)
            VStack(alignment: .leading, spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Action speed").font(.system(size: 13, weight: .semibold))
                    Text(mode?.detail ?? "How fast Reflex goes from step to step.")
                        .font(.system(size: 11.5)).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Picker("", selection: Binding(get: { mode ?? .balanced }, set: { choose($0) })) {
                    ForEach(SpeedMode.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                .disabled(mode == nil)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }
}

/// "Act in the background when possible", sent as `background_mode`.
struct BackgroundRow: View {
    let on: Bool?
    let set: (Bool) -> Void

    var body: some View {
        SettingsRow(symbol: "rectangle.on.rectangle", tint: Color(red: 0.45, green: 0.50, blue: 0.95),
                    title: "Act in the background when possible",
                    detail: "When an app allows it, Reflex acts there without bringing it to the front.") {
            Toggle("", isOn: Binding(get: { on ?? false }, set: { set($0) }))
                .toggleStyle(.switch).labelsHidden()
                .disabled(on == nil)
        }
    }
}

/// One setting: a tinted symbol, a title and a line, the control on the
/// right. The same card as the onboarding's permission rows.
/// "Show Reflex's yarn ball when it acts", with its Preview button
/// (disabled while the toggle is off) and Preview circle ("draw around",
/// shown even with the toggle off, as the real one is: it was asked for).
struct YarnBallRow: View {
    @Binding var on: Bool
    let preview: () -> Void
    var previewCircle: () -> Void = {}

    var body: some View {
        SettingsRow(symbol: "cursorarrow.motionlines", tint: Brand.glow, title: "Show Reflex's yarn ball when it acts",
                    detail: "A ball of yarn rolls to what Reflex acts on. It never moves your own pointer.") {
            HStack(spacing: 8) {
                // Stacked, so neither is cut in the narrow row.
                VStack(alignment: .trailing, spacing: 6) {
                    // Shell only: three made-up spots, no app touched.
                    Button("Preview") { preview() }
                        .buttonStyle(SmallCapsule(prominent: false))
                        .disabled(!on)
                        // The capsule style does not dim itself when disabled.
                        .opacity(on ? 1 : 0.4)
                        .help("Rolls the yarn ball to three spots on the screen. Touches no app.")
                    // Shell only: a loop round a made-up frame, no app touched.
                    Button("Preview circle") { previewCircle() }
                        .buttonStyle(SmallCapsule(prominent: false))
                        .help("Draws a loop of yarn round a made-up spot on the screen, as for \"draw around\". Touches no app.")
                }
                .fixedSize()
                Toggle("", isOn: $on).toggleStyle(.switch).labelsHidden()
            }
        }
    }
}

struct SettingsRow<Control: View>: View {
    let symbol: String
    let tint: Color
    let title: String
    let detail: String
    @ViewBuilder let control: Control

    var body: some View {
        HStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 8, style: .continuous).fill(tint.opacity(0.18))
                Image(systemName: symbol).font(.system(size: 14, weight: .semibold)).foregroundStyle(tint)
            }
            .frame(width: 34, height: 34)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.system(size: 13, weight: .semibold))
                Text(detail).font(.system(size: 11.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            control
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(minHeight: 58)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }
}
