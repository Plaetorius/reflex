// The menu-bar item, its menu, and the wiring between the engine's
// messages and the pill, the prompt, the command field and the talk key.
// No logic: every decision is the engine's. If the engine exits, the shell
// says so, offers a restart and does nothing on its own.
//
// Start-up needs nothing but the engine: no microphone permission, no
// speech helper, no models. Speech that is missing shows as a line in the
// menu (the engine's note or notice), never as an alert.
//
// Real input is only ever the user's explicit choice (the menu, Settings,
// or the onboarding's "Turn on Real input" button),
// and only when Accessibility
// and Input Monitoring are granted; otherwise the shell asks for them and
// stays in dry run.

import AppKit
import ReflexProtocol
import ReflexShellCore

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var statusItem: NSStatusItem!
    private var menuBarLook: MenuBarLook?
    private let menu = NSMenu()
    private let stateItem = NSMenuItem(title: "Starting the engine…", action: nil, keyEquivalent: "")
    private let noteItem = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    private let spendItem = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    /// The speech status ("Speech: off (no speech helper); typing works").
    /// A status line only: speech missing is never an alert.
    private let speechItem = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    private var speechLine: String?
    /// Shown only when the shortcut could not be registered.
    private let shortcutItem = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    private var dryItem: NSMenuItem!
    private var realItem: NSMenuItem!
    private var restartItem: NSMenuItem!

    private var engine: Engine?
    private let confirm = ConfirmPanel()
    private let micTest = MicTestWindow()
    /// Voice practice: labeled samples read with the talk key.
    private let practice = PracticeWindow()
    /// Reflex's own pointer, a yarn ball: shows where the engine acts.
    /// Drawn only.
    private let ghost = GhostCursorWindow()
    /// Settings' preview of the yarn ball, and its next step.
    private var yarnPreview = YarnPreview()
    /// Show-me mode (`annotate`): the ball points and stays; nothing pressed.
    private var showMe = ShowMe()
    private var showMeTimer: Timer?
    /// "Draw around" (`circle`): a loop of yarn round an element, for its
    /// hold; nothing pressed. Esc clears it while it shows.
    private var circleShow = CircleShow()
    private var circleTimer: Timer?
    private var circleEscMonitors: [Any] = []
    /// Shapes over the screen (`shape`): boxes, loops, arrows, labels, held;
    /// drawing only. Their X (and the loop's) closes every drawing.
    private let shapes = ShapesOverlay()
    /// The microphone muted (the engine's `mic_muted`, or the last change).
    private var micMuted = false
    /// Hands-free listening is on now (the engine's `listening`).
    private var handsFreeListening = false
    private var muteItem: NSMenuItem!
    /// "Which one? 1. … 2. …": the choices as rows to click.
    private let choicesPanel = ChoicesPanel()
    private var choicePrompt = ChoicePrompt()
    private var choiceTimer: Timer?
    /// The last speech status, for what changed.
    private var speechInfo: SpeechInfo?
    /// "Restart Reflex", shown while speech is off for good.
    private var restartAppItem: NSMenuItem!
    /// Replies read aloud (off unless turned on in Settings).
    private var replySpeech = ReplySpeech()
    private let voice = ReplyVoice()
    private var yarnPreviewTimer: Timer?
    /// A click on the menu's note line does this (the microphone line).
    private var noteAction: LineAction?
    private let typePanel = TypePanel()
    private var talkKey: TalkKeyMonitor?
    /// The configured talk key (from the hello).
    private var talkKeyInfo: TalkKey?
    /// Whether the monitors can see the key in other apps, when started.
    private var talkWatch: TalkKeyWatch?
    /// A talk_down went to the engine and its talk_up has not yet.
    private var talkSent = false
    private var speechState: SpeechState?
    private var engineVersion: String?
    private let talkItem = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    /// Kinds and outcome words of the last engine events (no text).
    private var diagnostics = DiagnosticsLog()
    private let commandKey = GlobalHotKey()
    private var typeItem: NSMenuItem!
    private var pillItem: NSMenuItem!
    /// Shown when a required permission is missing; opens Permissions….
    private var permissionItem: NSMenuItem!

    private let permissions = PermissionCenter(system: MacPermissions(), prompted: PromptedStore.load())
    private lazy var onboarding = OnboardingWindow(center: permissions)
    private lazy var settingsWindow = SettingsWindow(center: permissions)
    private let history = HistoryWindow()
    /// The engine's hello carried its permissions, so it answers
    /// `check_permissions`.
    private var engineReportsPermissions = false
    /// The engine's intended outcome for the current request, for the dry
    /// run result line.
    /// What the result line shows for the engine's messages, and how long.
    private var display = RequestDisplay()
    private var lineGeneration = 0
    private var linger: TimeInterval = 2.5
    private static let pillShownKey = "requestPillShown"
    private static let pillHintKey = "requestPillHintGiven"
    private var pillVisibility = PillVisibility(
        shown: true, hintGiven: UserDefaults.standard.bool(forKey: AppDelegate.pillHintKey))

    private var mode: Mode = .dryRun
    private var listening = false
    private var engineUp = false
    /// The engine takes `app_activated`; false after an older engine
    /// refused it, until the next engine says hello.
    private var forwardActivations = true
    private var activationObserver: NSObjectProtocol?
    private var routesDir: String?
    private var logFile: String?
    private var quitting = false
    /// The last corrected transcript, held in memory for "Edit last
    /// transcript…" only; never written anywhere.
    private var lastTranscript: String?

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        buildMenu()
        // The click is handled here and the menu popped up explicitly: the
        // status item's own menu stayed dead on one machine.
        if let b = statusItem.button {
            b.target = self
            b.action = #selector(statusClicked(_:))
            b.sendAction(on: [.leftMouseUp, .rightMouseUp])
        }
        buildMainMenu()
        refreshTitle()
        confirm.onAnswer = { [weak self] id, yes in self?.engine?.send(.confirm(id: id, yes: yes)) }
        // Only a prompt reported fully shown can take a spoken yes.
        confirm.onShown = { [weak self] id, fully in self?.engine?.send(.confirmShown(id: id, fully: fully)) }
        typePanel.onConfirmShown = { [weak self] id, fully in
            self?.engine?.send(.confirmShown(id: id, fully: fully))
        }
        typePanel.onConfirmSend = { [weak self] m in self?.engine?.send(m) }
        typePanel.onLineHidden = { [weak self] l in self?.display.hidden(l) }
        typePanel.onLineAction = { [weak self] a in self?.run(a) }
        // The panel calls this only after it is closed and no longer key.
        typePanel.send = { [weak self] m in
            self?.endCircle(on: m)
            if ChoicePrompt.ends(m) { self?.dismissChoices() }
            self?.engine?.send(m)
        }
        // A click on a choice answers as typing its number would.
        choicesPanel.onChoose = { [weak self] i in
            guard let self, self.engineUp, let m = self.choicePrompt.choices?.answer(i) else { return }
            self.send(m)
        }
        typePanel.onRestart = { [weak self] in self?.startEngine() }
        typePanel.ballLocation = { [weak self] in self?.ghost.ballLocation }
        // The yarn ball's string is tied to the cat in the pill.
        ghost.tie = { [weak self] target in self?.typePanel.yarnTie(toward: target) }
        typePanel.onYarnAnchorChanged = { [weak self] in self?.ghost.anchorChanged() }
        // The shortcut brings a hidden pill back, then focuses it.
        commandKey.onPress = { [weak self] in
            guard let self else { return }
            if !self.typePanel.pinned { self.setPillShown(true) }
            self.typePanel.toggle()
        }
        typePanel.onHide = { [weak self] in self?.hidePill() }
        // A reply left the pill: its voice stops with it.
        typePanel.onReplyDismissed = { [weak self] _, why in
            guard let self else { return }
            self.speak(why == .engineGone ? self.replySpeech.engineGone() : self.replySpeech.interrupt())
        }
        typePanel.onReplyMore = { [weak self] r in self?.history.showReply(r) }
        // "Replay as dry run": the engine runs the past request again, dry.
        history.onReplay = { [weak self] m in self?.send(m) }
        voice.onFinished = { [weak self] in
            guard let self else { return }
            self.speak(self.replySpeech.finished())
        }
        typePanel.onPermissions = { [weak self] in self?.openPermissions() }
        typePanel.onSettings = { [weak self] in self?.openSettings() }
        // The shortcut works before the engine is up, so the field can say
        // the engine is not running and offer a restart.
        setCommandKey(HotKeySpec.default)
        typePanel.setMode(mode)
        onboarding.onRelaunch = { [weak self] in self?.relaunch() }
        onboarding.onChange = { [weak self] in self?.refreshPermissionLine() }
        onboarding.onTick = { [weak self] in
            guard let self, self.engineReportsPermissions else { return }
            self.engine?.send(.checkPermissions)
        }
        onboarding.onTurnOnReal = { [weak self] in self?.chooseReal() }
        onboarding.onShowPill = { [weak self] in self?.setPillShown(true) }
        settingsWindow.onAsk = { [weak self] in self?.send(.getSettings) }
        settingsWindow.onPractice = { [weak self] in self?.openPractice() }
        settingsWindow.onPreviewYarn = { [weak self] in self?.previewYarn() }
        settingsWindow.onPreviewCircle = { [weak self] in self?.previewCircle() }
        // Automation (optional): read on window focus, never prompting; the
        // prompt only on an Allow click.
        settingsWindow.onFocus = { [weak self] in self?.checkAutomation() }
        onboarding.onFocus = { [weak self] in self?.checkAutomation() }
        AutomationModel.shared.onAllow = { [weak self] bundle in
            guard let self, self.engineUp else { return }
            self.send(.requestAutomation(bundleId: bundle))
        }
        practice.send = { [weak self] m in self?.send(m) }
        settingsWindow.onChange = { [weak self] c in
            // The yarn ball's pace follows the chosen speed at once.
            if case .speedMode(let m) = c { m.store(in: .standard) }
            // Muting shows at once on the cats (the engine confirms).
            if case .micMuted(let on) = c { self?.setMuted(on) }
            self?.send(.setSetting(c))
        }
        // Drawings: the X closes the shapes and the loop, and says so.
        shapes.reduced = {
            MotionPrefs(defaults: .standard).reduced(
                systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        }
        shapes.otherDrawings = { [weak self] in self?.ghost.heldLoopBox.map { [$0] } ?? [] }
        shapes.onClose = { [weak self] in
            guard let self else { return }
            self.applyCircle(self.circleShow.clear())
            if self.engineUp { self.send(.drawingsClosed) }
        }
        // "Forget" on a remembered preference: a typed request.
        settingsWindow.onForget = { [weak self] m in
            guard let self, self.engineUp else { return }
            self.send(m)
        }
        // Read replies aloud turned off: stop the voice now.
        settingsWindow.onReadAloud = { [weak self] on in
            guard let self, !on else { return }
            self.speak(self.replySpeech.interrupt())
        }
        // The same paths as the menu: Real input is checked for permissions.
        settingsWindow.onChooseMode = { [weak self] m in m == .real ? self?.chooseReal() : self?.chooseDry() }
        settingsWindow.onPress = { [weak self] p in
            guard let self else { return }
            self.onboarding.press(p)
            self.settingsWindow.permissionsChanged()
            self.refreshPermissionLine()
        }
        settingsWindow.onTick = { [weak self] in
            guard let self, self.engineUp, self.engineReportsPermissions else { return }
            self.engine?.send(.checkPermissions)
        }
        // Which app the user brought to the front, for "switch back": the
        // engine cannot observe NSWorkspace itself. Bundle id and process
        // id only; nothing is stored.
        activationObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            self?.forwardActivation(app)
        }
        history.file = HistoryLog.defaultURL(environment: ProcessInfo.processInfo.environment,
                                             home: NSHomeDirectory())
        refreshPermissionLine()
        if SelfCheck.enabled {
            for p in permissions.rows { SelfCheck.say("permission_\(p.rawValue)", permissions.state(p).label) }
            SelfCheck.say("real_input_blocker", permissions.realInputBlocker?.rawValue ?? "none")
            // Debug only: nothing typed is sent anywhere. With the engine
            // variant the engine starts (dry run, as configured) and only
            // the hello is exchanged.
            if SelfCheck.withEngine { startEngine() }
            SelfCheck.run(panel: typePanel, shortcut: commandKey.spec,
                          withEngine: SelfCheck.withEngine, engineUp: { [weak self] in self?.engineUp ?? false },
                          menuLines: { [weak self] in self?.menuLines() ?? [] })
            return
        }
        setPillShown(UserDefaults.standard.object(forKey: AppDelegate.pillShownKey) as? Bool ?? true)
        startEngine()
        if OnboardingFlow.showsAtLaunch(completed: OnboardingStore.completed,
                                        requiredMissing: !permissions.allRequiredGranted) {
            onboarding.show(automatic: true)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        quitting = true
        commandKey.unregister()
        talkKey?.stop()
        engine?.stop()
        if let o = activationObserver { NSWorkspace.shared.notificationCenter.removeObserver(o) }
    }

    /// Tells the engine an app came to the front (not Reflex itself, not
    /// an app without a bundle id). Only once the engine said hello, and
    /// never in the self-check, where only the hello is exchanged.
    private func forwardActivation(_ app: NSRunningApplication?) {
        guard let app, engineUp, forwardActivations, !SelfCheck.enabled else { return }
        if let m = ShellMessage.appActivation(
            bundleId: app.bundleIdentifier, pid: app.processIdentifier,
            ownPid: ProcessInfo.processInfo.processIdentifier, ownBundleId: Bundle.main.bundleIdentifier) {
            engine?.send(m)
        }
    }

    /// Registers the command field's shortcut. A failure is a menu line,
    /// never an alert; the menu item still opens the field.
    private func setCommandKey(_ spec: HotKeySpec) {
        if commandKey.spec == spec { return }
        let status = commandKey.register(spec)
        if status == noErr {
            shortcutItem.isHidden = true
            typePanel.shortcut = spec.display
            onboarding.shortcut = spec.display
            typeItem.title = "Type a request…  \(spec.display)"
        } else {
            shortcutItem.title = "Shortcut \(spec.display) is taken by another app (\(status))"
            shortcutItem.isHidden = false
            typeItem.title = "Type a request…"
        }
    }

    // MARK: Menu

    private func item(_ title: String, _ action: Selector, _ key: String = "") -> NSMenuItem {
        let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
        i.target = self
        return i
    }

    private func buildMenu() {
        stateItem.isEnabled = false
        noteItem.isEnabled = false
        noteItem.isHidden = true
        spendItem.isEnabled = false
        spendItem.isHidden = true
        speechItem.isEnabled = false
        speechItem.isHidden = true
        shortcutItem.isEnabled = false
        shortcutItem.isHidden = true
        dryItem = item("Dry run (nothing is sent)", #selector(chooseDry))
        realItem = item("Real input", #selector(chooseReal))
        restartItem = item("Restart engine", #selector(restartEngine))
        restartItem.isHidden = true
        restartAppItem = item(SpeechStatusLine.restartTitle, #selector(restartApp))
        restartAppItem.isHidden = true
        typeItem = item("Type a request…", #selector(typeRequest))
        pillItem = item("Show request pill", #selector(togglePill))
        muteItem = item(SettingsText.muteTitle, #selector(toggleMute))
        muteItem.isEnabled = false
        permissionItem = item("", #selector(openPermissions))
        permissionItem.isHidden = true
        talkItem.target = self
        talkItem.action = #selector(openPermissions)
        talkItem.isHidden = true
        menu.delegate = self
        for i in [
            stateItem, permissionItem!, speechItem, restartAppItem!, talkItem, noteItem, shortcutItem, restartItem!, .separator(),
            dryItem!, realItem!, .separator(),
            typeItem!, pillItem!, muteItem!,
            item("Stop", #selector(stopRequest)),
            item("Undo last correction", #selector(undoCorrection)),
            item("Edit last transcript…", #selector(editTranscript)), .separator(),
            item("Reload routes", #selector(reloadRoutes)),
            item("Open routes folder", #selector(openRoutes)),
            item("Open log", #selector(openLog)),
            spendItem, .separator(),
            item("Settings…", #selector(openSettings), ","),
            item("History…", #selector(openHistory)),
            item("Permissions…", #selector(openPermissions)),
            item("Test microphone…", #selector(testMicrophone)),
            item("Voice practice…", #selector(openPractice)),
            item("Copy diagnostics", #selector(copyDiagnostics)),
            item("Show onboarding again", #selector(showOnboarding)), .separator(),
            item("Quit Reflex", #selector(quit), "q"),
        ] {
            menu.addItem(i)
        }
    }

    /// The app menu (shown while a Reflex window is in front), so ⌘, opens
    /// Settings and the text fields get the standard edit keys.
    private func buildMainMenu() {
        let main = NSMenu()
        let appItem = NSMenuItem()
        let appMenu = NSMenu(title: "Reflex")
        appMenu.addItem(item("Settings…", #selector(openSettings), ","))
        appMenu.addItem(item("Show pill", #selector(showPill)))
        appMenu.addItem(item("History…", #selector(openHistory), "y"))
        appMenu.addItem(.separator())
        appMenu.addItem(NSMenuItem(title: "Hide Reflex", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h"))
        appMenu.addItem(.separator())
        appMenu.addItem(item("Quit Reflex", #selector(quit), "q"))
        appItem.submenu = appMenu
        main.addItem(appItem)

        let editItem = NSMenuItem()
        let edit = NSMenu(title: "Edit")
        edit.addItem(NSMenuItem(title: "Undo", action: Selector(("undo:")), keyEquivalent: "z"))
        let redo = NSMenuItem(title: "Redo", action: Selector(("redo:")), keyEquivalent: "z")
        redo.keyEquivalentModifierMask = [.command, .shift]
        edit.addItem(redo)
        edit.addItem(.separator())
        edit.addItem(NSMenuItem(title: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x"))
        edit.addItem(NSMenuItem(title: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c"))
        edit.addItem(NSMenuItem(title: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v"))
        edit.addItem(NSMenuItem(title: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a"))
        editItem.submenu = edit
        main.addItem(editItem)

        let windowItem = NSMenuItem()
        let windowMenu = NSMenu(title: "Window")
        windowMenu.addItem(NSMenuItem(title: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w"))
        windowItem.submenu = windowMenu
        main.addItem(windowItem)
        NSApp.mainMenu = main
    }

    /// The visible menu lines, for the self-check.
    func menuLines() -> [String] {
        menu.items.filter { !$0.isHidden && !$0.isSeparatorItem }.map(\.title)
    }

    func menuWillOpen(_ menu: NSMenu) {
        // One line on stderr, no content: tells a dead menu-bar click from
        // a menu that opened.
        FileHandle.standardError.write(Data((MenuBarClick.openLine + "\n").utf8))
        if engineUp { engine?.send(.spend) }
        if engineUp && engineReportsPermissions { engine?.send(.checkPermissions) }
        permissions.refresh()
        refreshPermissionLine()
    }

    /// The menu-bar cat was clicked (left or right): pop the menu up under
    /// it. One content-free line on stderr says the click arrived.
    @objc private func statusClicked(_ sender: NSStatusBarButton) {
        FileHandle.standardError.write(Data((MenuBarClick.clickLine + "\n").utf8))
        diagnostics.add(MenuBarClick.clickLine, at: Date())
        let at = MenuBarClick.menuOrigin(buttonHeight: sender.bounds.height, flipped: sender.isFlipped)
        sender.highlight(true)
        menu.popUp(positioning: nil, at: at, in: sender)
        sender.highlight(false)
    }

    private func refreshPermissionLine() {
        let line = permissions.menuLine
        permissionItem?.title = line ?? ""
        permissionItem?.isHidden = line == nil
        refreshTalkWatch()
    }

    /// Whether the talk key works in other apps. Monitors started before
    /// Accessibility was granted may stay blind, so they are started again
    /// when it is.
    private func refreshTalkWatch() {
        guard let key = talkKeyInfo else { talkItem.isHidden = true; return }
        let w = TalkKeyWatch.of(keycode: key.keycode,
                                accessibility: permissions.state(.accessibility) == .granted,
                                inputMonitoring: permissions.state(.inputMonitoring) == .granted)
        let line = w.menuLine(key.keycode)
        talkItem.title = line ?? ""
        talkItem.isHidden = line == nil
        let old = talkWatch
        talkWatch = w
        if let old, old != .everywhere, w == .everywhere, talkKey != nil, !SelfCheck.enabled {
            startTalkKey(key)
        }
    }

    /// Sends to the engine and keeps the kind for diagnostics.
    private func send(_ m: ShellMessage) {
        endCircle(on: m)
        if ChoicePrompt.ends(m) { dismissChoices() }
        diagnostics.sent(m, at: Date())
        engine?.send(m)
    }

    /// The menu-bar cat for a look, as a template image (the system tints
    /// it for a light or dark menu bar).
    static func menuBarImage(_ look: MenuBarLook) -> NSImage {
        let img = NSImage(size: look.size, flipped: false) { _ in
            guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
            look.draw(in: ctx)
            return true
        }
        img.isTemplate = true
        return img
    }

    // MARK: Dock menu

    /// The Dock icon's menu: new items on the same actions as the menu
    /// bar's (an item can be in one menu only).
    func applicationDockMenu(_ sender: NSApplication) -> NSMenu? {
        let m = NSMenu()
        m.addItem(item("Settings…", #selector(openSettings)))
        m.addItem(item("Show pill", #selector(showPill)))
        m.addItem(item("History…", #selector(openHistory)))
        m.addItem(item("Practice…", #selector(openPractice)))
        return m
    }

    @objc private func showPill() {
        setPillShown(true)
    }

    /// Re-reads the Automation targets (never prompts).
    private func checkAutomation() {
        guard engineUp else { return }
        send(.checkAutomation)
    }

    // MARK: Yarn ball preview

    /// Settings' "Preview": the yarn ball rolls to three made-up spots on
    /// the pill's display (tied to the cat when the pill is shown, else the
    /// free ball from the pointer), a pat at each, then reels back. Shell
    /// only: no engine message, no app read, no input.
    private func previewYarn() {
        let prefs = MotionPrefs(defaults: .standard)
        guard prefs.showCursor, let screen = ghost.previewScreen else { return }
        yarnPreview.start(in: screen.visibleFrame, now: CACurrentMediaTime())
        runYarnPreview()
    }

    private func runYarnPreview() {
        yarnPreviewTimer?.invalidate()
        yarnPreviewTimer = nil
        let prefs = MotionPrefs(defaults: .standard)
        guard prefs.showCursor else {
            // Turned off meanwhile.
            stopYarnPreview()
            return ghost.hide()
        }
        let reduced = prefs.reduced(systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        for e in yarnPreview.due(now: CACurrentMediaTime()) {
            switch e {
            case .point(let step):
                ghost.point(to: step.point, action: .press, label: step.label, reduced: reduced,
                            pace: SpeedMode.stored(in: .standard).rollScale)
            case .hide: ghost.hide()
            }
        }
        guard let next = yarnPreview.nextAt else { return }
        yarnPreviewTimer = Timer.scheduledTimer(withTimeInterval: max(next - CACurrentMediaTime(), 0) + 0.005,
                                                repeats: false) { [weak self] _ in self?.runYarnPreview() }
    }

    private func stopYarnPreview() {
        yarnPreview.cancel()
        yarnPreviewTimer?.invalidate()
        yarnPreviewTimer = nil
    }

    /// Settings' "Preview circle": the ball loops yarn round a made-up
    /// frame on the pill's display, as for "draw around", then goes back.
    /// Shell only: no engine message, no app read, no input.
    private func previewCircle() {
        guard let screen = ghost.previewScreen, let main = NSScreen.screens.first else { return }
        stopYarnPreview()
        stopShowMe()
        startCircle(CirclePreview.target(in: screen.visibleFrame, mainHeight: main.frame.height))
    }

    @objc private func copyDiagnostics() {
        let info = Bundle.main.infoDictionary ?? [:]
        var app = "Reflex \(info["CFBundleShortVersionString"] as? String ?? "dev")"
        if let build = info["CFBundleVersion"] as? String { app += " (\(build))" }
        if let commit = info["ReflexCommit"] as? String, !commit.isEmpty { app += " commit \(commit)" }
        if Bundle.main.bundleURL.pathExtension != "app" { app += ", not bundled" }
        var perms = permissions.rows.map { "\($0.name): \(permissions.stateLine($0))" }
        if let w = talkWatch { perms.append("Talk key seen in other apps: \(w == .everywhere ? "yes" : "no")") }
        let key = talkKeyInfo.map { "\(TalkKeyModel.name($0.keycode)) (\($0.name), keycode \($0.keycode))" } ?? "none yet"
        let text = DiagnosticsLog.report(
            app: app, engine: engineUp ? "version \(engineVersion ?? "?"), protocol \(supportedProtocol)" : nil,
            permissions: perms, talkKey: key, speech: speechState?.rawValue, mode: engineUp ? mode.rawValue : nil,
            log: diagnostics)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        say("Diagnostics copied (no request text).", fade: true)
    }

    private func refreshTitle() {
        guard let button = statusItem?.button else { return }
        // The cat, no words: an outline in dry run, a dot while listening,
        // asleep with the engine down. The menu's first line says it.
        let hearing = listening || handsFreeListening
        let look = MenuBarLook.of(dryRun: mode == .dryRun, listening: hearing, engineUp: engineUp, muted: micMuted)
        if look != menuBarLook || button.image == nil {
            menuBarLook = look
            button.image = AppDelegate.menuBarImage(look)
        }
        button.title = ""
        button.imagePosition = .imageOnly
        var tip = MenuBarLook.toolTip(dryRun: mode == .dryRun, listening: hearing, engineUp: engineUp, muted: micMuted)
        if engineUp, let note = SpeechStatusLine.menuBarNote(speechInfo) { tip += ", \(note)" }
        button.setAccessibilityLabel(tip)
        button.toolTip = tip
        muteItem?.state = micMuted ? .on : .off
        muteItem?.isEnabled = engineUp
        dryItem?.state = mode == .dryRun ? .on : .off
        realItem?.state = mode == .real ? .on : .off
        typePanel.setMode(mode)
        onboarding.mode = mode
        settingsWindow.mode = mode
    }

    private func setState(_ line: String) {
        stateItem.title = ResultLine.withoutDuration(line)
    }

    private func setNote(_ text: String, action: LineAction? = nil) {
        noteItem.title = text
        noteItem.isHidden = text.isEmpty
        noteAction = action
        noteItem.isEnabled = action != nil
        noteItem.target = action == nil ? nil : self
        noteItem.action = action == nil ? nil : #selector(noteClicked)
    }

    /// "Mute microphone": the engine keeps the microphone closed.
    @objc private func toggleMute() {
        guard engineUp else { return }
        let c = SettingChange.micMuted(!micMuted)
        setMuted(!micMuted)
        settingsWindow.changedElsewhere(c)
        send(.setSetting(c))
    }

    private func setMuted(_ on: Bool) {
        micMuted = on
        typePanel.setMuted(on)
        refreshTitle()
    }

    @objc private func chooseDry() { engine?.send(.setMode(.dryRun)) }
    /// Real input, the user's explicit choice. Only with Accessibility and
    /// Input Monitoring: otherwise ask for the missing one (the real macOS
    /// prompt, which also lists Reflex in System Settings), say why, open
    /// the permissions, and stay in dry run.
    @objc private func chooseReal() {
        permissions.refresh()
        if let p = permissions.realInputBlocker {
            if permissions.action(p) == .prompt { onboarding.press(p) }
            say(p.message, fade: false)
            refreshPermissionLine()
            onboarding.showPermissions()
            return
        }
        engine?.send(.setMode(.real))
    }
    @objc private func togglePill() { setPillShown(!typePanel.pinned) }
    @objc private func openPermissions() { onboarding.showPermissions() }
    @objc private func openSettings() { settingsWindow.show() }
    @objc private func openHistory() { history.show() }
    /// Records 3 s with the bundled speech helper, only on this click.
    @objc private func testMicrophone() { micTest.run() }
    /// Opens the practice window; it sends `practice_start` itself.
    @objc private func openPractice() { practice.show(engineUp: engineUp) }
    @objc private func noteClicked() {
        if let a = noteAction { run(a) }
    }
    private func run(_ a: LineAction) {
        if a == .openReflexSettings { return openSettings() }
        if a == .restartReflex { return relaunch() }
        if let url = URL(string: a.url) { NSWorkspace.shared.open(url) }
    }
    @objc private func showOnboarding() { onboarding.showFromStart() }

    private func setPillShown(_ on: Bool, then line: DisplayLine? = nil) {
        if on { pillVisibility.show() }
        typePanel.setPinned(on, then: line)
        pillItem?.state = on ? .on : .off
        UserDefaults.standard.set(on, forKey: AppDelegate.pillShownKey)
    }

    /// The pill's close button or Hide pill: hide it, and the first time
    /// say how to bring it back.
    private func hidePill() {
        let hint = pillVisibility.hide()
        UserDefaults.standard.set(pillVisibility.hintGiven, forKey: AppDelegate.pillHintKey)
        // The hint shows in the same pill, which then leaves.
        setPillShown(false, then: hint.map { display.say($0) })
        pillVisibility = PillVisibility(shown: false, hintGiven: pillVisibility.hintGiven)
    }

    /// A shell-side line (permission guidance, engine stopped, hints).
    /// `fade` false keeps it up longer; it still hides.
    private func say(_ text: String, fade: Bool) {
        show(display.say(text, stays: !fade))
    }

    /// One line from RequestDisplay, in the pill (a hidden pill comes back
    /// for the request and leaves again). A progress line that is still the latest after
    /// 10 s, with no end of the request, becomes "Still working…".
    private func show(_ line: DisplayLine?) {
        guard let line else { return }
        lineGeneration += 1
        let mine = lineGeneration
        onboarding.showResult(line.plain)
        typePanel.showLine(line)
        // A click on the line opens it; the action is also on the menu's
        // note line, which outlasts the line.
        if let a = line.action, a == .openMicrophoneSettings { setNote(line.text + " (click to open Settings)", action: a) }
        if line.style == .progress && line.text != RequestDisplay.stillWorking {
            DispatchQueue.main.asyncAfter(deadline: .now() + RequestDisplay.progressTimeout) { [weak self] in
                guard let self, self.lineGeneration == mine else { return }
                self.show(self.display.progressTimedOut())
            }
        }
    }

    /// Quit and reopen Reflex: stop the engine first, then start a small
    /// shell process that waits for this one to exit and opens the bundle
    /// again. Only from Reflex.app; otherwise say how.
    private func relaunch() {
        let bundle = Bundle.main.bundleURL
        guard bundle.pathExtension == "app" else {
            say("Quit Reflex and start it again.", fade: false)
            return
        }
        let pid = ProcessInfo.processInfo.processIdentifier
        let waiter = Process()
        waiter.executableURL = URL(fileURLWithPath: "/bin/sh")
        waiter.arguments = ["-c", "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 0.2; done; /usr/bin/open \"$2\"",
                            "reflex-reopen", String(pid), bundle.path]
        quitting = true
        engine?.stopAndWait(timeout: 3)
        do {
            try waiter.run()
        } catch {
            say("Could not reopen Reflex; quit and start it again.", fade: false)
            return
        }
        NSApp.terminate(nil)
    }
    /// Reflex opened again while running (a Dock click, Finder, Spotlight):
    /// give the front back to the app the user was in (requests act on the
    /// front app), show the pill, and offer Settings on it (a click on the
    /// line opens them), so there is always a way in even when the
    /// menu-bar cat is hidden or dead.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        NSApp.deactivate()
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.setPillShown(true)
            self.show(self.display.reopened(shortcut: self.commandKey.spec?.display ?? HotKeySpec.default.display))
        }
        return false
    }
    @objc private func typeRequest() {
        // Opens even with the engine down: the field then says so and
        // offers a restart. A hidden pill comes back.
        if !typePanel.pinned { setPillShown(true) }
        typePanel.show()
    }
    @objc private func undoCorrection() { engine?.send(.undo) }
    @objc private func editTranscript() {
        guard let last = lastTranscript else { return }
        typePanel.show(prefill: last, purpose: .editTranscript)
    }
    @objc private func stopRequest() { engine?.send(.cancel) }
    @objc private func reloadRoutes() { engine?.send(.reload) }
    @objc private func openRoutes() { open(routesDir) }
    @objc private func openLog() { open(logFile) }
    @objc private func quit() { NSApp.terminate(nil) }

    private func open(_ path: String?) {
        guard let path else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: path))
    }

    // MARK: Engine

    @objc private func restartEngine() { startEngine() }

    private func startEngine() {
        let e = Engine(
            onMessage: { [weak self] m in self?.handle(m) },
            onExit: { [weak self] code in self?.engineExited(code) })
        do {
            try e.start()
            engine = e
            restartItem.isHidden = true
            setState("Starting the engine…")
        } catch {
            engine = nil
            engineExited(-1, why: error.localizedDescription)
        }
    }

    private func engineExited(_ code: Int32, why: String? = nil) {
        engineUp = false
        typePanel.setEngineUp(false)
        settingsWindow.setEngineUp(false)
        history.setEngineUp(false)
        practice.setEngineUp(false)
        listening = false
        handsFreeListening = false
        typePanel.setHandsFreeListening(false)
        settingsWindow.setListening(false)
        shapes.clear()
        dismissChoices()
        talkSent = false  // nothing to close: the engine is gone
        talkKey?.stop()
        talkKey = nil
        confirm.dismiss()
        typePanel.resetConfirm()
        speak(replySpeech.engineGone())
        typePanel.dismissReply(.engineGone)
        stopShowMe()
        stopCircle()
        ghost.hide()
        display.engineGone()
        show(display.line)
        refreshTitle()
        if quitting { return }
        let line = "Engine stopped" + (why.map { ": \($0)" } ?? " (exit \(code))")
        setState(line)
        restartItem.isHidden = false
        say(line + ". Restart it from the menu.", fade: true)
    }

    private func handle(_ m: EngineMessage) {
        diagnostics.received(m, at: Date())
        // While voice practice runs the presses belong to its window: the
        // pill shows no listening, words or results for them (the engine
        // executes nothing meanwhile).
        guard practice.routesToPill(m) else { return }
        // The engine listens again: the last answer goes.
        if ReplyCard.endsReply(m) { typePanel.dismissReply(.nextRequest) }
        // A new request, or the request stopped (Esc Esc): the loop and the
        // shapes go.
        if CircleShow.endsCircle(m) {
            applyCircle(circleShow.clear())
            shapes.clear()
        }
        if ChoicePrompt.ends(m) { dismissChoices() }
        switch m {
        case .hello(let h):
            guard h.protocolVersion == supportedProtocol else {
                setState("Engine speaks protocol \(h.protocolVersion); this shell speaks \(supportedProtocol)")
                engine?.stop()
                return
            }
            engineUp = true
            typePanel.setEngineUp(true)
            // The yarn-ball toggle lives on this Mac; the engine reads no
            // target frames while it is off.
            send(.setSetting(MotionPrefs(defaults: .standard).engineSetting))
            if settingsWindow.isShown || onboarding.isShown { send(.checkAutomation) }
            if let key = h.commandKey {
                if let spec = HotKeySpec(key) {
                    setCommandKey(spec)
                } else {
                    shortcutItem.title = "command_key \(key.name) is not usable; the shortcut stays \(commandKey.spec?.display ?? "off")"
                    shortcutItem.isHidden = false
                }
            }
            mode = h.mode
            engineVersion = h.version
            talkKeyInfo = h.talkKey
            practice.talkKey = TalkKeyModel.name(h.talkKey.keycode)
            practice.setEngineUp(true)
            routesDir = h.routesDir
            logFile = h.logFile
            if let f = h.logFile, !f.isEmpty { history.file = URL(fileURLWithPath: f) }
            // How long a result stays. The position (top or bottom) was
            // the old separate line's; the pill keeps its own spot.
            linger = Double(h.overlay.lingerMs) / 1000
            display.linger = linger
            if let p = h.permissions {
                engineReportsPermissions = true
                permissions.setEngine(accessibility: p.accessibility, inputMonitoring: p.inputMonitoring)
                onboarding.permissionsChanged()
            }
            setNote(h.notes.joined(separator: "; "))
            if let sp = h.speech { showSpeech(sp) }
            showSpend(h.spend)
            setState("Ready")
            settingsWindow.setEngineUp(true)
            history.setEngineUp(true)
            if !SelfCheck.enabled {
                startTalkKey(h.talkKey)
                // For the mute state on the cats and the menu.
                send(.getSettings)
            }
            refreshTitle()
            // The app in front now, so the first switch has a "before".
            forwardActivations = true
            forwardActivation(NSWorkspace.shared.frontmostApplication)
        case .status(let state, let line, _, let dryRun, let reason):
            setState(line)
            listening = state == .listening
            refreshTitle()
            // Every terminal status (and idle) gives the line a hide time:
            // nothing stays up after a request ended.
            if state == .failed { permissions.refresh() }
            let guidance = state == .failed ? permissions.requestGuidance : nil
            show(display.status(state, line: line, dryRun: dryRun, reason: reason, guidance: guidance))
            if [.done, .failed, .stopped].contains(state) {
                refreshPermissionLine()
                history.requestFinished()
            }
        case .partial(let t):
            // Live words replace "Listening…" while the key is held.
            lastTranscript = t
            show(display.partial(t))
        case .heard(let text, let parts), .corrected(let text, let parts):
            // The final transcript, corrected words marked: it replaces the
            // live words; Reflex's part of the line stays.
            lastTranscript = text
            show(display.heard(text, parts: parts))
        case .intended(let t): show(display.intendedOutcome(t))
        case .ask(let t):
            show(display.ask(t))
            choicePrompt.ask(t, now: Date().timeIntervalSinceReferenceDate)
            showChoices()
        case .reply(let r):
            // An answer, in the grown pill; read aloud only with the
            // setting on and the engine's `speak`.
            onboarding.showResult(r.text)
            typePanel.showReply(r)
            speak(replySpeech.reply(r, readAloud: MotionPrefs(defaults: .standard).readAloud))
        case .step: break
        case .notice(let t):
            // The engine repeats each speech status as a notice for older
            // shells; this shell shows it in the menu only. Request
            // progress ("Looking for …", "Found …", "Learned: …") is shown
            // on the line only: in the menu it would outlive the request.
            if t == speechLine { break }
            if NoticeKind.of(t) == .other { setNote(t) }
            show(display.notice(t))
        case .mode(let m):
            let wasReal = mode == .real
            mode = m
            refreshTitle()
            if m == .real && !wasReal { say("Real input ON. Esc Esc stops.", fade: true) }
        case .confirm(let id, let description, let reasons, let ms):
            // Attached to the pill (a hidden pill comes back for it). Too
            // long to read in full above the pill: the separate panel.
            let attached = typePanel.showConfirm(id: id, question: description, reasons: reasons, countdownMs: ms)
            if !attached {
                confirm.show(id: id, description: description, reasons: reasons, countdownMs: ms)
            }
        case .confirmClosed(let id, _, _):
            confirm.close(id: id)
            typePanel.closeConfirm(id: id)
        case .spend(let line): showSpend(line)
        case .error(let message) where EngineSettingsSession.isSettingsError(message):
            // An engine without settings support refused get_settings or
            // set_setting: the Settings window says so; not a request error.
            settingsWindow.refused()
        case .error(let message) where ShellMessage.isAutomationError(message):
            // The engine cannot read or ask here: the row stays neutral.
            AutomationModel.shared.cannotAsk = true
        case .error(let message) where practice.error(message):
            // An older engine refused practice: its window says so.
            break
        case .error(let message) where ShellMessage.isReplayError(message):
            // An older engine refused replay: History says so.
            history.replayRefused()
        case .error(let message) where ShellMessage.isAppActivatedError(message):
            // An older engine refused app_activated: stop sending, say nothing.
            forwardActivations = false
        case .error(let message):
            // The engine could not use a line: nothing runs. Say so where
            // the request was made, not only in the menu.
            setNote("Engine: \(message)")
            show(display.error(message))
        case .speech(let sp): showSpeech(sp)
        case .permissions(let p):
            engineReportsPermissions = true
            permissions.setEngine(accessibility: p.accessibility, inputMonitoring: p.inputMonitoring)
            onboarding.permissionsChanged()
            settingsWindow.permissionsChanged()
            refreshPermissionLine()
        case .settings(let s):
            settingsWindow.received(s)
            if let m = s.micMuted, m != micMuted { setMuted(m) }
            // Kept for the yarn ball's pace.
            s.speedMode?.store(in: .standard)
        case .automation(let targets):
            AutomationModel.shared.answer = targets
            AutomationModel.shared.cannotAsk = false
        case .pointer(let p):
            // The engine's own pointer takes over from a preview or show-me.
            stopYarnPreview()
            stopShowMe()
            stopCircle()
            // Visual only: the engine acts through accessibility.
            let prefs = MotionPrefs(defaults: .standard)
            if prefs.showCursor {
                ghost.point(at: p, reduced: prefs.reduced(
                    systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion),
                            pace: SpeedMode.stored(in: .standard).rollScale)
            }
        case .pointerHide:
            stopShowMe()
            stopCircle()
            ghost.hide()
        case .annotate(let a):
            // Show-me: point and stay; never sends input. Shown even with
            // the yarn ball off for acting: the user asked to be shown.
            stopYarnPreview()
            stopCircle()
            applyShowMe(showMe.annotate(a, now: Date().timeIntervalSinceReferenceDate))
        case .annotateMenu(let m):
            // A menu command: its path in the pill, never a position (the
            // ball does not move toward the menu bar).
            show(display.menuStep(ShowMe.menuLine(m)))
        case .annotateClear: applyShowMe(showMe.clear())
        case .circle(let c):
            // "Draw around": loop yarn round it; never sends input. Shown
            // even with the yarn ball off for acting: the user asked for it.
            stopYarnPreview()
            stopShowMe()
            startCircle(c)
        case .circleMove(let f): applyCircle(circleShow.move(f))
        case .circleClear: applyCircle(circleShow.clear())
        case .shape(let sh): shapes.show(sh)
        case .shapeMove(let id, let f): shapes.move(id: id, frame: f)
        case .shapeClear(let id): shapes.clear(id: id)
        case .listening(let on):
            handsFreeListening = on
            typePanel.setHandsFreeListening(on)
            settingsWindow.setListening(on)
            refreshTitle()
        case .destinations(let d): settingsWindow.setDestinations(d)
        case .practice(let p): practice.received(p)
        case .bye, .unknown: break
        }
    }

    /// Performs ReplySpeech's effects in order: `speaking` goes to the
    /// engine before the voice starts and after it stops.
    private func speak(_ effects: [SpeechEffect]) {
        for e in effects {
            switch e {
            case .send(let m): if engineUp { send(m) }
            case .speak(let t):
                voice.speak(t)
                typePanel.setReplySpeaking(true)
            case .stop:
                voice.stop()
                typePanel.setReplySpeaking(false)
            }
        }
        if !replySpeech.speaking { typePanel.setReplySpeaking(false) }
    }

    /// Performs show-me's effects (drawing only) and waits for its end.
    private func applyShowMe(_ effects: [ShowMeEffect]) {
        let prefs = MotionPrefs(defaults: .standard)
        let reduced = prefs.reduced(systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        for e in effects {
            switch e {
            case .point(let a, let caption):
                ghost.annotate(a, caption: caption, reduced: reduced, pace: SpeedMode.stored(in: .standard).rollScale)
            case .reelBack: ghost.hide()
            }
        }
        showMeTimer?.invalidate()
        showMeTimer = nil
        guard let deadline = showMe.deadline else { return }
        let wait = max(deadline - Date().timeIntervalSinceReferenceDate, 0) + 0.02
        showMeTimer = Timer.scheduledTimer(withTimeInterval: wait, repeats: false) { [weak self] _ in
            guard let self else { return }
            self.applyShowMe(self.showMe.tick(now: Date().timeIntervalSinceReferenceDate))
        }
    }

    /// Draws a loop round `c` (from the engine or the preview) for its hold.
    private func startCircle(_ c: CircleTarget) {
        let prefs = MotionPrefs(defaults: .standard)
        let reduced = prefs.reduced(systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        let pace = SpeedMode.stored(in: .standard).rollScale
        applyCircle(circleShow.circle(c, now: Date().timeIntervalSinceReferenceDate,
                                      lead: YarnCircleTiming.lead(pace: pace, reduced: reduced)))
    }

    /// Performs the circle's effects (drawing only), waits for its hold,
    /// and watches Esc while a loop shows.
    private func applyCircle(_ effects: [CircleEffect]) {
        let prefs = MotionPrefs(defaults: .standard)
        let reduced = prefs.reduced(systemReduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        for e in effects {
            switch e {
            case .draw(let c, let caption):
                ghost.circle(c, caption: caption, reduced: reduced, pace: SpeedMode.stored(in: .standard).rollScale)
            case .move(let c): ghost.moveCircle(c)
            case .clear: ghost.hide()
            }
        }
        circleTimer?.invalidate()
        circleTimer = nil
        watchCircleEscape(circleShow.active)
        shapes.drawingsChanged()
        guard let deadline = circleShow.deadline else { return }
        let wait = max(deadline - Date().timeIntervalSinceReferenceDate, 0) + 0.02
        circleTimer = Timer.scheduledTimer(withTimeInterval: wait, repeats: false) { [weak self] _ in
            guard let self else { return }
            self.applyCircle(self.circleShow.tick(now: Date().timeIntervalSinceReferenceDate))
        }
    }

    /// A request starts or stops: the loop goes (the ball goes back).
    private func endCircle(on m: ShellMessage) {
        if CircleShow.endsCircle(m) {
            applyCircle(circleShow.clear())
            shapes.clear()
        }
    }

    /// The engine's pointer or show-me took the ball over, or the engine
    /// went: forget the loop, no reel here (the ball is moved by the caller).
    private func stopCircle() {
        circleShow.cancel()
        circleTimer?.invalidate()
        circleTimer = nil
        watchCircleEscape(false)
    }

    /// Esc clears a loop while one shows, wherever the keyboard is. Only
    /// Esc is looked at (the key goes on to the app in front), and only
    /// while a loop is up.
    private func watchCircleEscape(_ on: Bool) {
        if on && !circleEscMonitors.isEmpty { return }
        for m in circleEscMonitors { NSEvent.removeMonitor(m) }
        circleEscMonitors = []
        guard on else { return }
        let esc: UInt16 = 53
        if let g = NSEvent.addGlobalMonitorForEvents(matching: .keyDown, handler: { [weak self] e in
            guard e.keyCode == esc else { return }
            DispatchQueue.main.async { self.map { $0.applyCircle($0.circleShow.clear()) } }
        }) { circleEscMonitors.append(g) }
        if let l = NSEvent.addLocalMonitorForEvents(matching: .keyDown, handler: { [weak self] e in
            if e.keyCode == esc, let self { self.applyCircle(self.circleShow.clear()) }
            return e
        }) { circleEscMonitors.append(l) }
    }

    /// The engine's pointer took over, or the engine went: no reel here.
    private func stopShowMe() {
        showMe.cancel()
        showMeTimer?.invalidate()
        showMeTimer = nil
    }

    private func showSpeech(_ sp: SpeechInfo) {
        let previous = speechInfo
        speechInfo = sp
        speechState = sp.state
        speechLine = sp.line
        speechItem.title = sp.line
        speechItem.isHidden = sp.line.isEmpty
        restartAppItem?.isHidden = !SpeechStatusLine.offersRestart(sp)
        // Restarting, ready again, off: on the pill too.
        if let l = SpeechStatusLine.pillLine(sp, previous: previous) {
            show(display.speech(l.text, style: l.style, action: l.action))
        }
        refreshTitle()
    }

    @objc private func restartApp() { relaunch() }

    /// The rows for a numbered question, above the pill.
    private func showChoices() {
        choiceTimer?.invalidate()
        choiceTimer = nil
        guard let c = choicePrompt.choices, let deadline = choicePrompt.deadline else {
            choicesPanel.hide()
            return
        }
        choicesPanel.show(c, above: typePanel.pillScreenFrame)
        let wait = max(deadline - Date().timeIntervalSinceReferenceDate, 0) + 0.02
        choiceTimer = Timer.scheduledTimer(withTimeInterval: wait, repeats: false) { [weak self] _ in
            guard let self else { return }
            if self.choicePrompt.tick(now: Date().timeIntervalSinceReferenceDate) { self.showChoices() }
        }
    }

    private func dismissChoices() {
        guard choicePrompt.choices != nil else { return }
        choicePrompt.dismiss()
        showChoices()
    }

    private func showSpend(_ line: String?) {
        spendItem.title = line.map { "Fallback: \($0)" } ?? ""
        spendItem.isHidden = line == nil
    }

    private func startTalkKey(_ key: TalkKey) {
        talkKey?.stop()
        let k = TalkKeyMonitor(keycode: key.keycode)
        k.onDown = { [weak self] in self?.talkDown() }
        k.onUp = { [weak self] in self?.talkUp() }
        k.onCancel = { [weak self] in
            guard let self, self.talkSent else { return }
            self.send(.talkCancel)
        }
        k.start()
        talkKey = k
        refreshTalkWatch()
    }

    /// The talk key went down. While the speech models load (or speech is
    /// off) nothing is sent and the line says why; otherwise the engine
    /// decides (it answers `listening`, or a failure such as the missing
    /// microphone permission).
    private func talkDown() {
        guard engineUp else { return }
        // The talk key stops Reflex talking at once (the engine hears that
        // before the press), and the last answer goes.
        speak(replySpeech.interrupt())
        typePanel.dismissReply(.nextRequest)
        switch speechState {
        case .loading?:
            diagnostics.add("talk key: speech loading, not sent", at: Date())
            if !practice.holdsTalkKey { show(display.speechLoading()) }
            return
        case .off?:
            diagnostics.add("talk key: speech off, not sent", at: Date())
            say(speechLine ?? "Speech is off; typing works.", fade: true)
            return
        default:
            break
        }
        talkSent = true
        send(.talkDown)
    }

    private func talkUp() {
        guard talkSent else { return }
        talkSent = false
        send(.talkUp)
    }
}
