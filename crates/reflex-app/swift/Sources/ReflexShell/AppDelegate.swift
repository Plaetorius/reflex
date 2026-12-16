// The menu-bar item, its menu, and the wiring between the engine's
// messages and the overlay, the prompt, the command field and the talk key.
// No logic: every decision is the engine's. If the engine exits, the shell
// says so, offers a restart and does nothing on its own.
//
// Start-up needs nothing but the engine: no microphone permission, no
// speech helper, no models. Speech that is missing shows as a line in the
// menu (the engine's note or notice), never as an alert.

import AppKit
import ReflexProtocol
import ReflexShellCore

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var statusItem: NSStatusItem!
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
    private let overlay = Overlay()
    private let confirm = ConfirmPanel()
    private let typePanel = TypePanel()
    private var talkKey: TalkKeyMonitor?
    private let commandKey = GlobalHotKey()
    private var typeItem: NSMenuItem!

    private var mode: Mode = .dryRun
    private var listening = false
    private var engineUp = false
    private var routesDir: String?
    private var logFile: String?
    private var quitting = false
    /// The last corrected transcript, held in memory for "Edit last
    /// transcript…" only; never written anywhere.
    private var lastTranscript: String?

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        buildMenu()
        statusItem.menu = menu
        refreshTitle()
        confirm.onAnswer = { [weak self] id, yes in self?.engine?.send(.confirm(id: id, yes: yes)) }
        // The panel calls this only after it is closed and no longer key.
        typePanel.send = { [weak self] m in self?.engine?.send(m) }
        typePanel.onRestart = { [weak self] in self?.startEngine() }
        commandKey.onPress = { [weak self] in self?.typePanel.toggle() }
        // The shortcut works before the engine is up, so the field can say
        // the engine is not running and offer a restart.
        setCommandKey(HotKeySpec.default)
        if SelfCheck.enabled {
            // Debug only: nothing typed is sent anywhere. With the engine
            // variant the engine starts (dry run, as configured) and only
            // the hello is exchanged.
            if SelfCheck.withEngine { startEngine() }
            SelfCheck.run(panel: typePanel, shortcut: commandKey.spec,
                          withEngine: SelfCheck.withEngine, engineUp: { [weak self] in self?.engineUp ?? false },
                          menuLines: { [weak self] in self?.menuLines() ?? [] })
            return
        }
        startEngine()
    }

    func applicationWillTerminate(_ notification: Notification) {
        quitting = true
        commandKey.unregister()
        talkKey?.stop()
        engine?.stop()
    }

    /// Registers the command field's shortcut. A failure is a menu line,
    /// never an alert; the menu item still opens the field.
    private func setCommandKey(_ spec: HotKeySpec) {
        if commandKey.spec == spec { return }
        let status = commandKey.register(spec)
        if status == noErr {
            shortcutItem.isHidden = true
            typePanel.shortcut = spec.display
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
        typeItem = item("Type a request…", #selector(typeRequest))
        menu.delegate = self
        for i in [
            stateItem, speechItem, noteItem, shortcutItem, restartItem!, .separator(),
            dryItem!, realItem!, .separator(),
            typeItem!,
            item("Stop", #selector(stopRequest)),
            item("Undo last correction", #selector(undoCorrection)),
            item("Edit last transcript…", #selector(editTranscript)), .separator(),
            item("Reload routes", #selector(reloadRoutes)),
            item("Open routes folder", #selector(openRoutes)),
            item("Open log", #selector(openLog)),
            spendItem, .separator(),
            item("Quit Reflex", #selector(quit), "q"),
        ] {
            menu.addItem(i)
        }
    }

    /// The visible menu lines, for the self-check.
    func menuLines() -> [String] {
        menu.items.filter { !$0.isHidden && !$0.isSeparatorItem }.map(\.title)
    }

    func menuWillOpen(_ menu: NSMenu) {
        if engineUp { engine?.send(.spend) }
    }

    private func refreshTitle() {
        guard let button = statusItem?.button else { return }
        var text = listening ? "● Rx" : "Rx"
        var attrs: [NSAttributedString.Key: Any] = [:]
        if mode == .real {
            // The visible indicator for real input.
            text += " REAL"
            attrs[.foregroundColor] = NSColor.systemRed
        }
        if !engineUp { text += " (off)" }
        button.attributedTitle = NSAttributedString(string: text, attributes: attrs)
        button.toolTip = mode == .real ? "Reflex: real input is ON" : "Reflex: dry run"
        dryItem?.state = mode == .dryRun ? .on : .off
        realItem?.state = mode == .real ? .on : .off
    }

    private func setState(_ line: String) {
        stateItem.title = line
    }

    private func setNote(_ text: String) {
        noteItem.title = text
        noteItem.isHidden = text.isEmpty
    }

    @objc private func chooseDry() { engine?.send(.setMode(.dryRun)) }
    @objc private func chooseReal() { engine?.send(.setMode(.real)) }
    @objc private func typeRequest() {
        // Opens even with the engine down: the field then says so and
        // offers a restart.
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
        listening = false
        talkKey?.stop()
        talkKey = nil
        confirm.dismiss()
        refreshTitle()
        if quitting { return }
        let line = "Engine stopped" + (why.map { ": \($0)" } ?? " (exit \(code))")
        setState(line)
        restartItem.isHidden = false
        overlay.show(line + ". Restart it from the menu.", fade: true)
    }

    private func handle(_ m: EngineMessage) {
        switch m {
        case .hello(let h):
            guard h.protocolVersion == supportedProtocol else {
                setState("Engine speaks protocol \(h.protocolVersion); this shell speaks \(supportedProtocol)")
                engine?.stop()
                return
            }
            engineUp = true
            typePanel.setEngineUp(true)
            if let key = h.commandKey {
                if let spec = HotKeySpec(key) {
                    setCommandKey(spec)
                } else {
                    shortcutItem.title = "command_key \(key.name) is not usable; the shortcut stays \(commandKey.spec?.display ?? "off")"
                    shortcutItem.isHidden = false
                }
            }
            mode = h.mode
            routesDir = h.routesDir
            logFile = h.logFile
            overlay.atTop = h.overlay.position != "bottom"
            overlay.linger = Double(h.overlay.lingerMs) / 1000
            setNote(h.notes.joined(separator: "; "))
            if let sp = h.speech { showSpeech(sp) }
            showSpend(h.spend)
            setState("Ready")
            if !SelfCheck.enabled { startTalkKey(h.talkKey) }
            refreshTitle()
        case .status(let state, let line, _, _, _):
            setState(line)
            listening = state == .listening
            refreshTitle()
            switch state {
            case .listening: overlay.show("Listening…", fade: false)
            case .working, .idle: break
            case .done, .failed, .stopped: overlay.show(line, fade: true)
            }
        case .partial(let t):
            lastTranscript = t
            overlay.show(t, fade: false)
        case .corrected(let text, let parts):
            lastTranscript = text
            overlay.showCorrected(parts.map { ($0.text, $0.heard != nil) })
        case .intended(let t): overlay.show(t, fade: false)
        case .ask(let t): overlay.show(t, fade: true)
        case .reply(let t): overlay.show(t, fade: true)
        case .step: break
        case .notice(let t):
            // The engine repeats each speech status as a notice for older
            // shells; this shell shows it in the menu only.
            if t == speechLine { break }
            setNote(t)
            overlay.show(t, fade: true)
        case .mode(let m):
            mode = m
            refreshTitle()
        case .confirm(let id, let description, let reasons, let ms):
            confirm.show(id: id, description: description, reasons: reasons, countdownMs: ms)
        case .confirmClosed(let id, _, _): confirm.close(id: id)
        case .spend(let line): showSpend(line)
        case .error(let message): setNote("Engine: \(message)")
        case .speech(let sp): showSpeech(sp)
        case .bye, .unknown: break
        }
    }

    private func showSpeech(_ sp: SpeechInfo) {
        speechLine = sp.line
        speechItem.title = sp.line
        speechItem.isHidden = sp.line.isEmpty
    }

    private func showSpend(_ line: String?) {
        spendItem.title = line.map { "Fallback: \($0)" } ?? ""
        spendItem.isHidden = line == nil
    }

    private func startTalkKey(_ key: TalkKey) {
        talkKey?.stop()
        let k = TalkKeyMonitor(keycode: key.keycode)
        k.onDown = { [weak self] in self?.engine?.send(.talkDown) }
        k.onUp = { [weak self] in self?.engine?.send(.talkUp) }
        k.onCancel = { [weak self] in self?.engine?.send(.talkCancel) }
        k.start()
        talkKey = k
    }
}
