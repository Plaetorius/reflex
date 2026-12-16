// The first-run onboarding window: Welcome, Permissions, Reopen (only when
// a grant needs it), Try it, Done. The look is OnboardingView (SwiftUI);
// the steps and when Continue is allowed are OnboardingFlow's answer; the
// permission rows are PermissionCenter's. The step is saved in UserDefaults
// so the onboarding resumes after Reflex is reopened.
//
// It never switches to Real input by itself. Try it has a "Turn on Real
// input" button only as the user's explicit choice: never the default
// button, and it goes through the same permission check as the menu.

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

enum OnboardingStore {
    private static let stepKey = "onboardingStep"
    private static let completedKey = "onboardingCompleted"
    static var completed: Bool {
        get { UserDefaults.standard.bool(forKey: completedKey) }
        set { UserDefaults.standard.set(newValue, forKey: completedKey) }
    }
    static var step: Int? {
        get { UserDefaults.standard.object(forKey: stepKey) as? Int }
        set { UserDefaults.standard.set(newValue, forKey: stepKey) }
    }
}

final class OnboardingWindow: NSObject, NSWindowDelegate {
    let center: PermissionCenter
    private let model: OnboardingModel
    var flow: OnboardingFlow { model.flow }

    /// Quit and reopen Reflex (the step to resume at is already saved).
    var onRelaunch: () -> Void = {}
    /// A permission state changed (the menu's warning line follows it).
    var onChange: () -> Void = {}
    /// Every second while open: the shell asks the engine to re-check.
    var onTick: () -> Void = {}
    /// The explicit "Turn on Real input" choice (same path as the menu).
    var onTurnOnReal: () -> Void = {}
    /// Show the request pill (Try it).
    var onShowPill: () -> Void = {}

    var shortcut: String {
        get { model.shortcut }
        set { model.shortcut = newValue }
    }
    var mode: Mode {
        get { model.mode }
        set { model.mode = newValue }
    }

    private let window: NSWindow
    private var timer: Timer?
    private var activeObserver: Any?

    init(center: PermissionCenter) {
        self.center = center
        model = OnboardingModel(
            center: center,
            flow: OnboardingFlow(savedStep: OnboardingStore.step, completed: OnboardingStore.completed))
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 520, height: 650),
            styleMask: [.titled, .closable, .fullSizeContentView], backing: .buffered, defer: true)
        super.init()
        window.title = "Reflex"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.standardWindowButton(.miniaturizeButton)?.isHidden = true
        window.standardWindowButton(.zoomButton)?.isHidden = true
        if #available(macOS 26, *) {
            // The glass is the window's background.
            window.isOpaque = false
            window.backgroundColor = .clear
        }
        window.delegate = self

        model.onContinue = { [weak self] in self?.continuePressed() }
        model.onBack = { [weak self] in self?.go { $0.back() } }
        model.onSkip = { [weak self] in self?.go { $0.skip() } }
        model.onPress = { [weak self] p in self?.press(p) }
        model.onRelaunch = { [weak self] in self?.relaunch() }
        model.onTurnOnReal = { [weak self] in self?.onTurnOnReal() }
        model.onShowPill = { [weak self] in self?.onShowPill() }

        let host = NSHostingView(rootView: OnboardingView(model: model, icon: NSApp.applicationIconImage))
        host.frame = NSRect(x: 0, y: 0, width: 520, height: 650)
        window.contentView = host
    }

    var isShown: Bool { window.isVisible }
    private var previousApp: NSRunningApplication?

    /// `automatic`: shown at launch (a later showing starts at the
    /// permissions when the first run is already finished).
    func show(automatic: Bool = false) {
        if automatic { model.flow.startForLaunch() }
        refresh()
        // Remember the app in front: requests act on the front app, so it
        // gets the front back when this window closes.
        if let front = NSWorkspace.shared.frontmostApplication,
           front.processIdentifier != ProcessInfo.processInfo.processIdentifier {
            previousApp = front
        }
        NSApp.activate()
        if !window.isVisible { window.center() }
        window.makeKeyAndOrderFront(nil)
        startWatching()
    }

    /// Show onboarding again: from the start.
    func showFromStart() {
        go { $0.reopen() }
        show()
    }

    /// Opens on the permissions step (Permissions… in the menu).
    func showPermissions() {
        var f = model.flow
        while f.step.rawValue > OnboardingStep.permissions.rawValue { f.back() }
        if f.step == .welcome { f.next(center) }
        model.flow = f
        save()
        show()
    }

    /// Presses a permission's button (also from choosing Real input).
    func press(_ p: Permission) {
        if center.press(p) == .relaunch { return relaunch() }
        PromptedStore.save(center.prompted)
        model.revision += 1
    }

    /// The latest result line, shown on Try it.
    func showResult(_ text: String) { model.result = text }

    /// The engine reported its permissions.
    func permissionsChanged() {
        model.revision += 1
        onChange()
    }

    private func continuePressed() {
        go { [center] in $0.next(center) }
        if model.flow.completed { window.close() }
    }

    /// Changes the step, animated (a quick slide and fade; a fade only
    /// with Reduce Motion, which the view decides).
    private func go(_ change: (inout OnboardingFlow) -> Void) {
        var f = model.flow
        change(&f)
        withAnimation(.easeOut(duration: 0.18)) { model.flow = f }
        save()
    }

    private func relaunch() {
        OnboardingStore.step = model.flow.resumeStepAfterRelaunch.rawValue
        onRelaunch()
    }

    private func save() {
        OnboardingStore.step = model.flow.step.rawValue
        OnboardingStore.completed = model.flow.completed
    }

    private func refresh() {
        center.refresh()
        model.revision += 1
    }

    private func startWatching() {
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.tick() }
        if activeObserver == nil {
            activeObserver = NotificationCenter.default.addObserver(
                forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main
            ) { [weak self] _ in self?.tick() }
        }
    }

    private func tick() {
        onTick()
        if center.refresh() {
            withAnimation(.easeOut(duration: 0.2)) { model.revision += 1 }
            onChange()
        }
    }

    /// The window came to the front: re-read Automation (never prompts).
    var onFocus: () -> Void = {}
    func windowDidBecomeKey(_ notification: Notification) { onFocus() }

    func windowWillClose(_ notification: Notification) {
        timer?.invalidate()
        timer = nil
        if let activeObserver { NotificationCenter.default.removeObserver(activeObserver) }
        activeObserver = nil
        // Give the front back (with a Dock icon, Reflex would otherwise
        // stay the front app and a request would be about Reflex).
        if NSApp.isActive, let app = previousApp, !app.isTerminated {
            app.activate()
        }
        previousApp = nil
    }
}
