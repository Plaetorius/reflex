// The permission checks and prompts (the real PermissionSystem). The
// onboarding window that uses them is OnboardingWindow.swift.

import AVFoundation
import AppKit
import ApplicationServices
import CoreGraphics
import ReflexShellCore

/// The real system calls behind PermissionSystem.
final class MacPermissions: PermissionSystem {
    func state(_ p: Permission) -> PermissionState {
        switch p {
        case .accessibility:
            return AXIsProcessTrusted() ? .granted : .notGranted
        case .inputMonitoring:
            return CGPreflightListenEventAccess() ? .granted : .notGranted
        case .microphone:
            switch AVCaptureDevice.authorizationStatus(for: .audio) {
            case .authorized: return .granted
            case .notDetermined: return .notGranted
            default: return .denied
            }
        }
    }

    func prompt(_ p: Permission) {
        switch p {
        case .accessibility:
            let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
            _ = AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
        case .inputMonitoring:
            // Shows the prompt once and lists Reflex under Input Monitoring.
            _ = CGRequestListenEventAccess()
        case .microphone:
            // Without a usage description (not run from Reflex.app) macOS
            // would end the process; open the pane instead.
            guard Bundle.main.object(forInfoDictionaryKey: "NSMicrophoneUsageDescription") != nil else {
                openSettings(p)
                return
            }
            AVCaptureDevice.requestAccess(for: .audio) { _ in }
        }
    }

    func openSettings(_ p: Permission) {
        if let url = URL(string: p.settingsURL) { NSWorkspace.shared.open(url) }
    }
}

/// The names of the permissions whose prompt was already shown, so the
/// next press opens System Settings. Names only, in UserDefaults.
enum PromptedStore {
    private static let key = "permissionsPrompted"
    static func load() -> Set<Permission> {
        Set((UserDefaults.standard.stringArray(forKey: key) ?? []).compactMap(Permission.init(rawValue:)))
    }
    static func save(_ s: Set<Permission>) {
        UserDefaults.standard.set(s.map(\.rawValue).sorted(), forKey: key)
    }
}

