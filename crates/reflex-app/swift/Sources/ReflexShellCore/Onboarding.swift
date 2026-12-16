// The first-run onboarding's steps, without AppKit: which step comes next,
// when Continue is allowed, where to resume after a relaunch, and when the
// window shows by itself. It never switches the mode.

public enum OnboardingStep: Int, CaseIterable, Equatable, Sendable {
    case welcome, permissions, restart, tryIt, done

    public var title: String {
        switch self {
        case .welcome: return "Welcome to Reflex"
        case .permissions: return "Permissions"
        case .restart: return "Reopen Reflex"
        case .tryIt: return "Try it"
        case .done: return "You are set"
        }
    }
}

public struct OnboardingFlow: Equatable, Sendable {
    public private(set) var step: OnboardingStep
    public private(set) var completed: Bool
    /// Permissions were skipped: Reflex stays in dry run only.
    public private(set) var skippedPermissions = false

    public init(savedStep: Int?, completed: Bool) {
        self.completed = completed
        step = savedStep.flatMap(OnboardingStep.init(rawValue:)) ?? .welcome
    }

    /// Shown by itself at launch: the first run (not finished yet), or a
    /// required permission is missing.
    public static func showsAtLaunch(completed: Bool, requiredMissing: Bool) -> Bool {
        !completed || requiredMissing
    }

    /// Where an automatic showing starts: the saved step while the first
    /// run is not finished, else straight at the permissions.
    public mutating func startForLaunch() {
        if completed { step = .permissions }
    }

    /// The dots: which of them is current.
    public var progress: (index: Int, count: Int) {
        (step.rawValue, OnboardingStep.allCases.count)
    }

    public var canGoBack: Bool { step != .welcome }
    public var canSkip: Bool { step == .permissions }

    public func canContinue(_ center: PermissionCenter) -> Bool {
        switch step {
        case .permissions: return center.allRequiredGranted
        case .restart: return !center.relaunchAdvised
        default: return true
        }
    }

    public var continueTitle: String { step == .done ? "Finish" : "Continue" }

    public mutating func next(_ center: PermissionCenter) {
        guard canContinue(center) else { return }
        switch step {
        case .welcome: step = .permissions
        case .permissions:
            skippedPermissions = false
            step = center.relaunchAdvised ? .restart : .tryIt
        case .restart: step = .tryIt
        case .tryIt: step = .done
        case .done: completed = true
        }
    }

    public mutating func back() {
        switch step {
        case .welcome: break
        case .permissions: step = .welcome
        case .restart, .tryIt: step = .permissions
        case .done: step = .tryIt
        }
    }

    /// Skip for now: on to Try it, in dry run only.
    public mutating func skip() {
        guard canSkip else { return }
        skippedPermissions = true
        step = .tryIt
    }

    /// The step to save before Reflex quits to reopen: the one after
    /// Restart, so the onboarding resumes there.
    public var resumeStepAfterRelaunch: OnboardingStep {
        step == .restart || step == .permissions ? .tryIt : step
    }

    public mutating func reopen() {
        step = .welcome
    }
}
